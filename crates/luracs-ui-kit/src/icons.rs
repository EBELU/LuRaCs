//! Crisp vector-painted geometric icons for the Craft UI kit.
//!
//! Every icon is rendered directly via [`egui::Painter`] primitives (`1.5 px` stroke),
//! guaranteeing crisp rendering at any DPI with zero emoji or missing-glyph tofu.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

/// Normalized `[0.0, 1.0]` coordinate mapper into a centered square inside `rect`.
struct Canvas {
    origin: Pos2,
    side: f32,
    stroke: Stroke,
    color: Color32,
}

/// Generic vector icon identifiers for workbench chrome, toolbars, and panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconId {
    /// Three-line hamburger menu glyph.
    Menu,
    /// Shelved books library glyph.
    Library,
    /// Concentric target crosshair glyph.
    Crosshair,
    /// Folded-corner document glyph.
    Docs,
    /// Eight-tooth gear settings glyph.
    Settings,
    /// Corner focus brackets with centered dot.
    Focus,
    /// Multi-peak line chart over axes.
    LineChart,
    /// 3×3 grid with highlighted center cell.
    Grid,
    /// Folded three-panel map glyph.
    Map,
    /// Stopwatch / measurement timer glyph.
    Measure,
    /// Orbital atom ring with nucleus and satellites.
    Atom,
    /// Oscilloscope waveform glyph.
    Waveform,
    /// Square range brackets glyph.
    RangeBrackets,
    /// Circled information (`i`) glyph.
    Info,
    /// Sliders / property inspector glyph.
    Inspector,
    /// Graduated ruler / calibration glyph.
    Ruler,
    /// Gaussian bell-curve glyph.
    BellCurve,
    /// Smooth spline curve glyph.
    Curve,
    /// Stacked horizontal waves glyph.
    Waves,
    /// Vertical peak marker glyph.
    PeakMarker,
    /// Pulse / heartbeat trace glyph.
    Pulse,
    /// Terminal / command console prompt glyph.
    Console,
    /// Lined log list glyph.
    Log,
    /// Magnifying glass search glyph.
    Search,
    /// Right-pointing play triangle glyph.
    Play,
    /// Solid stop square glyph.
    Stop,
    /// Plus (`+`) add glyph.
    Plus,
    /// Diagonal cross (`×`) close glyph.
    Close,
    /// Downward-pointing chevron glyph.
    ChevronDown,
    /// Rightward-pointing chevron glyph.
    ChevronRight,
    /// Double left-pointing chevron (`«`) collapse glyph.
    ChevronsLeft,
    /// Double right-pointing chevron (`»`) collapse glyph.
    ChevronsRight,
    /// USB trident connector glyph.
    Usb,
    /// Bluetooth rune glyph.
    Bluetooth,
    /// Network / globe connectivity glyph.
    Network,
    /// GPS satellite / location pin glyph.
    Gps,
    /// CPU / hardware chip glyph.
    Cpu,
    /// Circular reset / reload arrow glyph.
    Reset,
    /// Floating pane / detach window glyph.
    Float,
    /// External window / pop-out arrow glyph.
    ExternalLink,
    /// Return-in-app down-left arrow glyph.
    ArrowDownLeft,
    /// Stacked layers / re-dock glyph.
    Layers,
    /// Checkmark selection glyph.
    Check,
    /// Warning triangle with exclamation glyph.
    AlertTriangle,
    /// Circled error cross glyph.
    XCircle,
}

/// Computes a centered square [`Rect`] of side `size` clamped to fit inside `outer`.
#[must_use]
pub fn icon_rect_in(outer: Rect, size: f32) -> Rect {
    Rect::from_center_size(
        outer.center(),
        Vec2::splat(size.min(outer.width()).min(outer.height())),
    )
}

/// Paints a crisp geometric vector icon inside `rect` with `color`.
#[allow(clippy::too_many_lines)]
pub fn paint_icon(painter: &Painter, rect: Rect, icon: IconId, color: Color32) {
    let c = Canvas::new(rect, color);
    match icon {
        IconId::Menu => {
            c.line(painter, 0.12, 0.24, 0.88, 0.24);
            c.line(painter, 0.12, 0.50, 0.88, 0.50);
            c.line(painter, 0.12, 0.76, 0.88, 0.76);
        }
        IconId::Library => {
            c.rect(painter, 0.10, 0.16, 0.30, 0.84, 0.04);
            c.rect(painter, 0.36, 0.16, 0.56, 0.84, 0.04);
            c.poly(
                painter,
                &[(0.64, 0.18), (0.82, 0.15), (0.92, 0.82), (0.74, 0.85)],
                true,
            );
        }
        IconId::Crosshair => {
            // Concentric target rings with four axis ticks.
            c.circle(painter, 0.50, 0.50, 0.14);
            c.circle(painter, 0.50, 0.50, 0.38);
            c.line(painter, 0.50, 0.06, 0.50, 0.22);
            c.line(painter, 0.50, 0.78, 0.50, 0.94);
            c.line(painter, 0.06, 0.50, 0.22, 0.50);
            c.line(painter, 0.78, 0.50, 0.94, 0.50);
        }
        IconId::Docs => {
            c.poly(
                painter,
                &[
                    (0.20, 0.10),
                    (0.62, 0.10),
                    (0.82, 0.30),
                    (0.82, 0.90),
                    (0.20, 0.90),
                ],
                true,
            );
            c.poly(painter, &[(0.60, 0.10), (0.60, 0.32), (0.82, 0.32)], false);
            c.line(painter, 0.32, 0.52, 0.68, 0.52);
            c.line(painter, 0.32, 0.68, 0.68, 0.68);
        }
        IconId::Settings => {
            c.circle(painter, 0.50, 0.50, 0.18);
            c.circle(painter, 0.50, 0.50, 0.34);
            for i in 0..8u8 {
                let angle = f32::from(i) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                c.line(
                    painter,
                    0.34f32.mul_add(cos, 0.50),
                    0.34f32.mul_add(sin, 0.50),
                    0.46f32.mul_add(cos, 0.50),
                    0.46f32.mul_add(sin, 0.50),
                );
            }
        }
        IconId::Focus => {
            // Fullscreen / focus frame brackets with inner dot.
            c.poly(painter, &[(0.12, 0.34), (0.12, 0.12), (0.34, 0.12)], false);
            c.poly(painter, &[(0.66, 0.12), (0.88, 0.12), (0.88, 0.34)], false);
            c.poly(painter, &[(0.88, 0.66), (0.88, 0.88), (0.66, 0.88)], false);
            c.poly(painter, &[(0.34, 0.88), (0.12, 0.88), (0.12, 0.66)], false);
            c.dot(painter, 0.50, 0.50, 0.10);
        }
        IconId::LineChart => {
            // Multi-peak line chart over axes.
            c.poly(painter, &[(0.10, 0.14), (0.10, 0.86), (0.90, 0.86)], false);
            c.poly(
                painter,
                &[
                    (0.16, 0.78),
                    (0.28, 0.72),
                    (0.38, 0.24),
                    (0.48, 0.70),
                    (0.62, 0.64),
                    (0.72, 0.42),
                    (0.84, 0.78),
                ],
                false,
            );
        }
        IconId::Grid => {
            // 3x3 heatmap grid with highlighted center cell.
            c.rect(painter, 0.10, 0.14, 0.90, 0.86, 0.06);
            c.line(painter, 0.10, 0.38, 0.90, 0.38);
            c.line(painter, 0.10, 0.62, 0.90, 0.62);
            c.line(painter, 0.38, 0.14, 0.38, 0.86);
            c.line(painter, 0.64, 0.14, 0.64, 0.86);
            c.fill_rect(painter, 0.40, 0.40, 0.62, 0.60, 0.02);
        }
        IconId::Map => {
            // Folded 3-panel map.
            c.poly(
                painter,
                &[
                    (0.10, 0.22),
                    (0.36, 0.14),
                    (0.64, 0.24),
                    (0.90, 0.16),
                    (0.90, 0.78),
                    (0.64, 0.86),
                    (0.36, 0.76),
                    (0.10, 0.84),
                ],
                true,
            );
            c.line(painter, 0.36, 0.14, 0.36, 0.76);
            c.line(painter, 0.64, 0.24, 0.64, 0.86);
        }
        IconId::Measure => {
            // Stopwatch / timer.
            c.circle(painter, 0.50, 0.56, 0.34);
            c.line(painter, 0.38, 0.12, 0.62, 0.12);
            c.line(painter, 0.50, 0.12, 0.50, 0.22);
            c.line(painter, 0.50, 0.56, 0.68, 0.40);
            c.dot(painter, 0.50, 0.56, 0.05);
        }
        IconId::Atom => {
            // Orbital ring with nucleus and satellites.
            c.dot(painter, 0.50, 0.50, 0.09);
            c.circle(painter, 0.50, 0.50, 0.36);
            c.dot(painter, 0.86, 0.50, 0.06);
            c.dot(painter, 0.26, 0.22, 0.06);
        }
        IconId::Waveform => {
            // Bipolar waveform over center baseline.
            c.line(painter, 0.10, 0.50, 0.90, 0.50);
            c.poly(
                painter,
                &[
                    (0.12, 0.50),
                    (0.26, 0.48),
                    (0.38, 0.16),
                    (0.50, 0.50),
                    (0.62, 0.84),
                    (0.74, 0.52),
                    (0.88, 0.50),
                ],
                false,
            );
        }
        IconId::RangeBrackets => {
            // Vertical range brackets around a curve.
            c.line(painter, 0.20, 0.14, 0.20, 0.86);
            c.line(painter, 0.80, 0.14, 0.80, 0.86);
            c.poly(
                painter,
                &[
                    (0.24, 0.78),
                    (0.40, 0.70),
                    (0.50, 0.26),
                    (0.60, 0.70),
                    (0.76, 0.78),
                ],
                false,
            );
        }
        IconId::Info => {
            c.circle(painter, 0.50, 0.50, 0.40);
            c.dot(painter, 0.50, 0.30, 0.05);
            c.line(painter, 0.50, 0.44, 0.50, 0.72);
        }
        IconId::Inspector => {
            // Sliders / inspector controls.
            c.line(painter, 0.12, 0.26, 0.88, 0.26);
            c.line(painter, 0.12, 0.50, 0.88, 0.50);
            c.line(painter, 0.12, 0.74, 0.88, 0.74);
            c.dot(painter, 0.34, 0.26, 0.08);
            c.dot(painter, 0.68, 0.50, 0.08);
            c.dot(painter, 0.44, 0.74, 0.08);
        }
        IconId::Ruler => {
            // Ruler with measurement ticks.
            c.rect(painter, 0.12, 0.32, 0.88, 0.68, 0.06);
            c.line(painter, 0.30, 0.32, 0.30, 0.50);
            c.line(painter, 0.50, 0.32, 0.50, 0.56);
            c.line(painter, 0.70, 0.32, 0.70, 0.50);
        }
        IconId::BellCurve => {
            // Bell curve with horizontal width bar.
            c.poly(
                painter,
                &[
                    (0.12, 0.82),
                    (0.28, 0.72),
                    (0.42, 0.22),
                    (0.50, 0.14),
                    (0.58, 0.22),
                    (0.72, 0.72),
                    (0.88, 0.82),
                ],
                false,
            );
            c.line(painter, 0.30, 0.50, 0.70, 0.50);
        }
        IconId::Curve => {
            // Smooth peaked curve over axes.
            c.poly(painter, &[(0.12, 0.14), (0.12, 0.86), (0.88, 0.86)], false);
            c.poly(
                painter,
                &[(0.18, 0.76), (0.32, 0.28), (0.54, 0.36), (0.84, 0.62)],
                false,
            );
        }
        IconId::Waves => {
            // Dual overlapping curves with vertical divider.
            c.poly(
                painter,
                &[
                    (0.10, 0.82),
                    (0.28, 0.26),
                    (0.48, 0.62),
                    (0.68, 0.30),
                    (0.90, 0.82),
                ],
                false,
            );
            c.line(painter, 0.48, 0.20, 0.48, 0.84);
        }
        IconId::PeakMarker => {
            // Peak curve with top marker dot.
            c.poly(
                painter,
                &[
                    (0.12, 0.84),
                    (0.34, 0.72),
                    (0.50, 0.24),
                    (0.66, 0.72),
                    (0.88, 0.84),
                ],
                false,
            );
            c.dot(painter, 0.50, 0.16, 0.07);
        }
        IconId::Pulse => {
            // Activity / pulse trace.
            c.poly(
                painter,
                &[
                    (0.08, 0.52),
                    (0.26, 0.52),
                    (0.38, 0.18),
                    (0.54, 0.82),
                    (0.68, 0.44),
                    (0.78, 0.52),
                    (0.92, 0.52),
                ],
                false,
            );
        }
        IconId::Console => {
            // Terminal prompt `>_`.
            c.rect(painter, 0.10, 0.16, 0.90, 0.84, 0.08);
            c.poly(painter, &[(0.24, 0.36), (0.40, 0.50), (0.24, 0.64)], false);
            c.line(painter, 0.48, 0.64, 0.74, 0.64);
        }
        IconId::Log => {
            // Structured log lines with bullet dots.
            for y in [0.24, 0.50, 0.76] {
                c.dot(painter, 0.18, y, 0.055);
                c.line(painter, 0.34, y, 0.86, y);
            }
        }
        IconId::Search => {
            c.circle(painter, 0.42, 0.42, 0.28);
            c.line(painter, 0.63, 0.63, 0.88, 0.88);
        }
        IconId::Play => {
            let pts = vec![c.p(0.26, 0.16), c.p(0.84, 0.50), c.p(0.26, 0.84)];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        IconId::Stop => {
            c.fill_rect(painter, 0.22, 0.22, 0.78, 0.78, 0.08);
        }
        IconId::Plus => {
            c.line(painter, 0.50, 0.16, 0.50, 0.84);
            c.line(painter, 0.16, 0.50, 0.84, 0.50);
        }
        IconId::Close => {
            c.line(painter, 0.22, 0.22, 0.78, 0.78);
            c.line(painter, 0.78, 0.22, 0.22, 0.78);
        }
        IconId::ChevronDown => {
            c.poly(painter, &[(0.20, 0.34), (0.50, 0.66), (0.80, 0.34)], false);
        }
        IconId::ChevronRight => {
            c.poly(painter, &[(0.34, 0.20), (0.66, 0.50), (0.34, 0.80)], false);
        }
        IconId::ChevronsLeft => {
            c.poly(painter, &[(0.48, 0.22), (0.20, 0.50), (0.48, 0.78)], false);
            c.poly(painter, &[(0.80, 0.22), (0.52, 0.50), (0.80, 0.78)], false);
        }
        IconId::ChevronsRight => {
            c.poly(painter, &[(0.20, 0.22), (0.48, 0.50), (0.20, 0.78)], false);
            c.poly(painter, &[(0.52, 0.22), (0.80, 0.50), (0.52, 0.78)], false);
        }
        IconId::Usb => {
            c.line(painter, 0.50, 0.14, 0.50, 0.86);
            c.poly(painter, &[(0.38, 0.26), (0.50, 0.14), (0.62, 0.26)], false);
            c.poly(painter, &[(0.50, 0.64), (0.24, 0.48), (0.24, 0.34)], false);
            c.poly(painter, &[(0.50, 0.54), (0.76, 0.38), (0.76, 0.28)], false);
            c.dot(painter, 0.24, 0.32, 0.06);
            c.dot(painter, 0.76, 0.26, 0.06);
            c.dot(painter, 0.50, 0.86, 0.07);
        }
        IconId::Bluetooth => {
            c.poly(
                painter,
                &[
                    (0.28, 0.32),
                    (0.72, 0.68),
                    (0.50, 0.88),
                    (0.50, 0.12),
                    (0.72, 0.32),
                    (0.28, 0.68),
                ],
                false,
            );
        }
        IconId::Network => {
            // Globe / network node.
            c.circle(painter, 0.50, 0.50, 0.38);
            c.line(painter, 0.12, 0.50, 0.88, 0.50);
            c.line(painter, 0.50, 0.12, 0.50, 0.88);
            c.poly(painter, &[(0.50, 0.12), (0.32, 0.50), (0.50, 0.88)], false);
            c.poly(painter, &[(0.50, 0.12), (0.68, 0.50), (0.50, 0.88)], false);
        }
        IconId::Gps => {
            // Location pin.
            c.circle(painter, 0.50, 0.38, 0.12);
            c.poly(
                painter,
                &[
                    (0.50, 0.88),
                    (0.24, 0.50),
                    (0.24, 0.34),
                    (0.36, 0.16),
                    (0.64, 0.16),
                    (0.76, 0.34),
                    (0.76, 0.50),
                ],
                true,
            );
        }
        IconId::Cpu => {
            // IC chip with pins.
            c.rect(painter, 0.26, 0.26, 0.74, 0.74, 0.06);
            for t in [0.38, 0.62] {
                c.line(painter, t, 0.10, t, 0.26);
                c.line(painter, t, 0.74, t, 0.90);
                c.line(painter, 0.10, t, 0.26, t);
                c.line(painter, 0.74, t, 0.90, t);
            }
        }
        IconId::Reset => {
            // Counter-clockwise reset arrow.
            c.poly(
                painter,
                &[
                    (0.22, 0.36),
                    (0.36, 0.18),
                    (0.66, 0.18),
                    (0.84, 0.36),
                    (0.84, 0.64),
                    (0.66, 0.82),
                    (0.36, 0.82),
                    (0.20, 0.66),
                ],
                false,
            );
            c.poly(painter, &[(0.16, 0.18), (0.20, 0.40), (0.42, 0.36)], false);
        }
        IconId::Float => {
            // Overlapping detached window.
            c.rect(painter, 0.14, 0.34, 0.66, 0.86, 0.06);
            c.rect(painter, 0.34, 0.14, 0.86, 0.66, 0.06);
        }
        IconId::ExternalLink => {
            // Open frame with arrow pointing out to top-right (pop out to native OS window).
            c.poly(
                painter,
                &[
                    (0.48, 0.22),
                    (0.16, 0.22),
                    (0.16, 0.84),
                    (0.78, 0.84),
                    (0.78, 0.52),
                ],
                false,
            );
            c.poly(painter, &[(0.58, 0.16), (0.84, 0.16), (0.84, 0.42)], false);
            c.line(painter, 0.44, 0.56, 0.84, 0.16);
        }
        IconId::ArrowDownLeft => {
            // Open frame with arrow pointing inward to bottom-left (return to in-app window).
            c.poly(
                painter,
                &[
                    (0.48, 0.22),
                    (0.16, 0.22),
                    (0.16, 0.84),
                    (0.78, 0.84),
                    (0.78, 0.52),
                ],
                false,
            );
            c.line(painter, 0.84, 0.16, 0.44, 0.56);
            c.poly(painter, &[(0.44, 0.34), (0.44, 0.56), (0.66, 0.56)], false);
        }
        IconId::Layers => {
            // Stacked isometric layers.
            c.poly(
                painter,
                &[(0.50, 0.14), (0.88, 0.34), (0.50, 0.54), (0.12, 0.34)],
                true,
            );
            c.poly(painter, &[(0.12, 0.54), (0.50, 0.74), (0.88, 0.54)], false);
            c.poly(painter, &[(0.12, 0.70), (0.50, 0.90), (0.88, 0.70)], false);
        }
        IconId::Check => {
            c.circle(painter, 0.50, 0.50, 0.40);
            c.poly(painter, &[(0.31, 0.52), (0.45, 0.66), (0.71, 0.36)], false);
        }
        IconId::AlertTriangle => {
            c.poly(painter, &[(0.50, 0.14), (0.88, 0.84), (0.12, 0.84)], true);
            c.line(painter, 0.50, 0.38, 0.50, 0.58);
            c.dot(painter, 0.50, 0.72, 0.045);
        }
        IconId::XCircle => {
            c.circle(painter, 0.50, 0.50, 0.40);
            c.line(painter, 0.35, 0.35, 0.65, 0.65);
            c.line(painter, 0.65, 0.35, 0.35, 0.65);
        }
    }
}

impl Canvas {
    fn circle(&self, painter: &Painter, cx: f32, cy: f32, radius: f32) {
        painter.circle_stroke(self.p(cx, cy), radius * self.side, self.stroke);
    }

    fn dot(&self, painter: &Painter, cx: f32, cy: f32, radius: f32) {
        painter.circle_filled(self.p(cx, cy), (radius * self.side).max(1.0), self.color);
    }

    fn fill_rect(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32, rounding: f32) {
        let cr = CornerRadius::same((rounding * self.side).round().clamp(0.0, 255.0) as u8);
        painter.rect_filled(self.r(x0, y0, x1, y1), cr, self.color);
    }

    fn line(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32) {
        painter.line_segment([self.p(x0, y0), self.p(x1, y1)], self.stroke);
    }

    fn new(rect: Rect, color: Color32) -> Self {
        // INVARIANT: Map normalized `[0.0, 1.0]` glyph coordinates into a centered inset square
        // with stroke width clamped to `[1.2, 2.0]` pt so strokes never clip `rect` at small sizes.
        let side = rect.width().min(rect.height()).max(1.0);
        let inset = (side * 0.12).min(2.0);
        let inner = 2.0f32.mul_add(-inset, side).max(1.0);
        let center = rect.center();
        let origin = Pos2::new(inner.mul_add(-0.5, center.x), inner.mul_add(-0.5, center.y));
        let width = (side * 0.095).clamp(1.2, 2.0);
        Self {
            origin,
            side: inner,
            stroke: Stroke::new(width, color),
            color,
        }
    }

    const fn p(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(
            x.mul_add(self.side, self.origin.x),
            y.mul_add(self.side, self.origin.y),
        )
    }

    fn poly(&self, painter: &Painter, pts: &[(f32, f32)], closed: bool) {
        let points: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        if closed {
            painter.add(Shape::closed_line(points, self.stroke));
        } else {
            painter.add(Shape::line(points, self.stroke));
        }
    }

    const fn r(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.p(x0, y0), self.p(x1, y1))
    }

    fn rect(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32, rounding: f32) {
        let cr = CornerRadius::same((rounding * self.side).round().clamp(0.0, 255.0) as u8);
        painter.rect_stroke(self.r(x0, y0, x1, y1), cr, self.stroke, StrokeKind::Middle);
    }
}

impl IconId {
    /// Complete ordered list of all icon variants (useful for exhaustiveness tests).
    pub const ALL: [Self; 45] = [
        Self::Menu,
        Self::Library,
        Self::Crosshair,
        Self::Docs,
        Self::Settings,
        Self::Focus,
        Self::LineChart,
        Self::Grid,
        Self::Map,
        Self::Measure,
        Self::Atom,
        Self::Waveform,
        Self::RangeBrackets,
        Self::Info,
        Self::Inspector,
        Self::Ruler,
        Self::BellCurve,
        Self::Curve,
        Self::Waves,
        Self::PeakMarker,
        Self::Pulse,
        Self::Console,
        Self::Log,
        Self::Search,
        Self::Play,
        Self::Stop,
        Self::Plus,
        Self::Close,
        Self::ChevronDown,
        Self::ChevronRight,
        Self::ChevronsLeft,
        Self::ChevronsRight,
        Self::Usb,
        Self::Bluetooth,
        Self::Network,
        Self::Gps,
        Self::Cpu,
        Self::Reset,
        Self::Float,
        Self::ExternalLink,
        Self::ArrowDownLeft,
        Self::Layers,
        Self::Check,
        Self::AlertTriangle,
        Self::XCircle,
    ];
}
