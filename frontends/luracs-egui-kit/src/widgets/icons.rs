//! Crisp domain-specific vector icons for `LuRaCs` scientific instrumentation and workbench UI.
//!
//! Implements [`craft_ui_contract::primitives::Glyph`] so domain icons can be passed directly into
//! `craft-ui-widgets` and `craft-ui-panels` components as [`craft_ui_contract::primitives::IconSpec`].

use craft_ui_contract::contract::{MemoKey, MemoProps};
use craft_ui_contract::primitives::{Glyph, IconSpec};
use craft_ui_contract::style::UiTokens;
use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

/// Normalized `[0.0, 1.0]` coordinate mapper into a centered square inside `rect`.
struct Canvas {
    origin: Pos2,
    side: f32,
    stroke: Stroke,
    color: Color32,
}

/// Domain vector icon identifiers for `LuRaCs` scientific panels, hardware, and workbench chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconId {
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
    /// Stacked layers / re-dock glyph.
    Layers,
    /// Three horizontally centered overflow dots (`⋯`).
    MoreHorizontal,
}

impl IconId {
    /// Returns a `&'static` reference to this variant for use with [`craft_ui_contract::primitives::IconSpec`].
    #[must_use]
    pub const fn as_static(self) -> &'static Self {
        match self {
            Self::Library => &Self::Library,
            Self::Crosshair => &Self::Crosshair,
            Self::Docs => &Self::Docs,
            Self::Settings => &Self::Settings,
            Self::Focus => &Self::Focus,
            Self::LineChart => &Self::LineChart,
            Self::Grid => &Self::Grid,
            Self::Map => &Self::Map,
            Self::Measure => &Self::Measure,
            Self::Atom => &Self::Atom,
            Self::Waveform => &Self::Waveform,
            Self::RangeBrackets => &Self::RangeBrackets,
            Self::Info => &Self::Info,
            Self::Inspector => &Self::Inspector,
            Self::Ruler => &Self::Ruler,
            Self::BellCurve => &Self::BellCurve,
            Self::Curve => &Self::Curve,
            Self::Waves => &Self::Waves,
            Self::PeakMarker => &Self::PeakMarker,
            Self::Pulse => &Self::Pulse,
            Self::Console => &Self::Console,
            Self::Log => &Self::Log,
            Self::Search => &Self::Search,
            Self::Play => &Self::Play,
            Self::Stop => &Self::Stop,
            Self::Plus => &Self::Plus,
            Self::Close => &Self::Close,
            Self::ChevronDown => &Self::ChevronDown,
            Self::Usb => &Self::Usb,
            Self::Bluetooth => &Self::Bluetooth,
            Self::Network => &Self::Network,
            Self::Gps => &Self::Gps,
            Self::Cpu => &Self::Cpu,
            Self::Reset => &Self::Reset,
            Self::Layers => &Self::Layers,
            Self::MoreHorizontal => &Self::MoreHorizontal,
        }
    }

    /// Wraps this icon as a [`craft_ui_contract::primitives::IconSpec`] for `craft-ui-*` widgets.
    #[must_use]
    pub fn spec(self) -> IconSpec<'static> {
        IconSpec::glyph(self.as_static())
    }
}

impl MemoProps for IconId {
    fn key(&self, key: &mut MemoKey) {
        key.feed_hash(self);
    }
}

impl Glyph for IconId {
    fn paint(
        &self,
        painter: &Painter,
        _tokens: &UiTokens,
        rect: Rect,
        color: Color32,
        _mirrored: bool,
    ) {
        paint_icon(painter, rect, *self, color);
    }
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
pub fn paint_icon(painter: &Painter, rect: Rect, icon: IconId, color: Color32) {
    let c = Canvas::new(rect, color);
    match icon {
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
            c.poly(painter, &[(0.12, 0.34), (0.12, 0.12), (0.34, 0.12)], false);
            c.poly(painter, &[(0.66, 0.12), (0.88, 0.12), (0.88, 0.34)], false);
            c.poly(painter, &[(0.88, 0.66), (0.88, 0.88), (0.66, 0.88)], false);
            c.poly(painter, &[(0.34, 0.88), (0.12, 0.88), (0.12, 0.66)], false);
            c.dot(painter, 0.50, 0.50, 0.10);
        }
        IconId::LineChart => {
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
            c.rect(painter, 0.10, 0.14, 0.90, 0.86, 0.06);
            c.line(painter, 0.10, 0.38, 0.90, 0.38);
            c.line(painter, 0.10, 0.62, 0.90, 0.62);
            c.line(painter, 0.38, 0.14, 0.38, 0.86);
            c.line(painter, 0.64, 0.14, 0.64, 0.86);
            c.fill_rect(painter, 0.40, 0.40, 0.62, 0.60, 0.02);
        }
        IconId::Map => {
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
            c.circle(painter, 0.50, 0.56, 0.34);
            c.line(painter, 0.38, 0.12, 0.62, 0.12);
            c.line(painter, 0.50, 0.12, 0.50, 0.22);
            c.line(painter, 0.50, 0.56, 0.68, 0.40);
            c.dot(painter, 0.50, 0.56, 0.05);
        }
        IconId::Atom => {
            c.dot(painter, 0.50, 0.50, 0.09);
            c.circle(painter, 0.50, 0.50, 0.36);
            c.dot(painter, 0.86, 0.50, 0.06);
            c.dot(painter, 0.26, 0.22, 0.06);
        }
        IconId::Waveform => {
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
            c.line(painter, 0.12, 0.26, 0.88, 0.26);
            c.line(painter, 0.12, 0.50, 0.88, 0.50);
            c.line(painter, 0.12, 0.74, 0.88, 0.74);
            c.dot(painter, 0.34, 0.26, 0.08);
            c.dot(painter, 0.68, 0.50, 0.08);
            c.dot(painter, 0.44, 0.74, 0.08);
        }
        IconId::Ruler => {
            c.rect(painter, 0.12, 0.32, 0.88, 0.68, 0.06);
            c.line(painter, 0.30, 0.32, 0.30, 0.50);
            c.line(painter, 0.50, 0.32, 0.50, 0.56);
            c.line(painter, 0.70, 0.32, 0.70, 0.50);
        }
        IconId::BellCurve => {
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
            c.poly(painter, &[(0.12, 0.14), (0.12, 0.86), (0.88, 0.86)], false);
            c.poly(
                painter,
                &[(0.18, 0.76), (0.32, 0.28), (0.54, 0.36), (0.84, 0.62)],
                false,
            );
        }
        IconId::Waves => {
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
            c.rect(painter, 0.10, 0.16, 0.90, 0.84, 0.08);
            c.poly(painter, &[(0.24, 0.36), (0.40, 0.50), (0.24, 0.64)], false);
            c.line(painter, 0.48, 0.64, 0.74, 0.64);
        }
        IconId::Log => {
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
            c.circle(painter, 0.50, 0.50, 0.38);
            c.line(painter, 0.12, 0.50, 0.88, 0.50);
            c.line(painter, 0.50, 0.12, 0.50, 0.88);
            c.poly(painter, &[(0.50, 0.12), (0.32, 0.50), (0.50, 0.88)], false);
            c.poly(painter, &[(0.50, 0.12), (0.68, 0.50), (0.50, 0.88)], false);
        }
        IconId::Gps => {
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
            c.rect(painter, 0.26, 0.26, 0.74, 0.74, 0.06);
            for t in [0.38, 0.62] {
                c.line(painter, t, 0.10, t, 0.26);
                c.line(painter, t, 0.74, t, 0.90);
                c.line(painter, 0.10, t, 0.26, t);
                c.line(painter, 0.74, t, 0.90, t);
            }
        }
        IconId::Reset => {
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
        IconId::Layers => {
            c.poly(
                painter,
                &[(0.50, 0.14), (0.88, 0.34), (0.50, 0.54), (0.12, 0.34)],
                true,
            );
            c.poly(painter, &[(0.12, 0.54), (0.50, 0.74), (0.88, 0.54)], false);
            c.poly(painter, &[(0.12, 0.70), (0.50, 0.90), (0.88, 0.70)], false);
        }
        IconId::MoreHorizontal => {
            for x in [0.22, 0.50, 0.78] {
                c.dot(painter, x, 0.50, 0.085);
            }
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
