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
    color: Color32,
    origin: Pos2,
    side: f32,
    stroke: Stroke,
}

#[derive(Clone, Copy)]
enum ChromeIcon {
    Console,
    Crosshair,
    Docs,
    Focus,
    Grid,
    Info,
    Inspector,
    Layers,
    Library,
    Log,
    Map,
    Measure,
    Settings,
}

#[derive(Clone, Copy)]
enum DeviceIcon {
    Bluetooth,
    Cpu,
    Gps,
    Network,
    Usb,
}

/// Domain vector icon identifiers for `LuRaCs` scientific panels, hardware, and workbench chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconId {
    /// Orbital atom ring with nucleus and satellites.
    Atom,
    /// Gaussian bell-curve glyph.
    BellCurve,
    /// Bluetooth rune glyph.
    Bluetooth,
    /// Downward-pointing chevron glyph.
    ChevronDown,
    /// Diagonal cross (`×`) close glyph.
    Close,
    /// Terminal / command console prompt glyph.
    Console,
    /// CPU / hardware chip glyph.
    Cpu,
    /// Concentric target crosshair glyph.
    Crosshair,
    /// Smooth spline curve glyph.
    Curve,
    /// Folded-corner document glyph.
    Docs,
    /// Corner focus brackets with centered dot.
    Focus,
    /// GPS satellite / location pin glyph.
    Gps,
    /// 3×3 grid with highlighted center cell.
    Grid,
    /// Circled information (`i`) glyph.
    Info,
    /// Sliders / property inspector glyph.
    Inspector,
    /// Stacked layers / re-dock glyph.
    Layers,
    /// Shelved books library glyph.
    Library,
    /// Multi-peak line chart over axes.
    LineChart,
    /// Lined log list glyph.
    Log,
    /// Folded three-panel map glyph.
    Map,
    /// Stopwatch / measurement timer glyph.
    Measure,
    /// Three horizontally centered overflow dots (`⋯`).
    MoreHorizontal,
    /// Network / globe connectivity glyph.
    Network,
    /// Vertical peak marker glyph.
    PeakMarker,
    /// Right-pointing play triangle glyph.
    Play,
    /// Plus (`+`) add glyph.
    Plus,
    /// Pulse / heartbeat trace glyph.
    Pulse,
    /// Square range brackets glyph.
    RangeBrackets,
    /// Circular reset / reload arrow glyph.
    Reset,
    /// Graduated ruler / calibration glyph.
    Ruler,
    /// Magnifying glass search glyph.
    Search,
    /// Eight-tooth gear settings glyph.
    Settings,
    /// Solid stop square glyph.
    Stop,
    /// USB trident connector glyph.
    Usb,
    /// Oscilloscope waveform glyph.
    Waveform,
    /// Stacked horizontal waves glyph.
    Waves,
}

#[derive(Clone, Copy)]
enum PhysicsIcon {
    Atom,
    BellCurve,
    Curve,
    LineChart,
    PeakMarker,
    Pulse,
    RangeBrackets,
    Ruler,
    Waveform,
    Waves,
}

impl Canvas {
    fn circle(&self, painter: &Painter, cx: f32, cy: f32, radius: f32) {
        painter.circle_stroke(self.point(cx, cy), radius * self.side, self.stroke);
    }

    fn dot(&self, painter: &Painter, cx: f32, cy: f32, radius: f32) {
        painter.circle_filled(
            self.point(cx, cy),
            (radius * self.side).max(1.0),
            self.color,
        );
    }

    fn fill_rect(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32, rounding: f32) {
        let cr = CornerRadius::same(f32_to_u8_clamped(rounding * self.side));
        painter.rect_filled(self.rect_of(x0, y0, x1, y1), cr, self.color);
    }

    fn line(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32) {
        painter.line_segment([self.point(x0, y0), self.point(x1, y1)], self.stroke);
    }

    fn new(rect: Rect, color: Color32) -> Self {
        let side = rect.width().min(rect.height()).max(1.0);
        let inset = (side * 0.12).min(2.0);
        let inner = 2.0_f32.mul_add(-inset, side).max(1.0);
        let center = rect.center();
        let origin = Pos2::new(inner.mul_add(-0.5, center.x), inner.mul_add(-0.5, center.y));
        let width = (side * 0.095).clamp(1.2, 2.0);
        Self {
            color,
            origin,
            side: inner,
            stroke: Stroke::new(width, color),
        }
    }

    const fn point(&self, x_pos: f32, y_pos: f32) -> Pos2 {
        Pos2::new(
            x_pos.mul_add(self.side, self.origin.x),
            y_pos.mul_add(self.side, self.origin.y),
        )
    }

    fn poly(&self, painter: &Painter, pts: &[(f32, f32)], closed: bool) {
        let points: Vec<Pos2> = pts
            .iter()
            .map(|&(x_pos, y_pos)| self.point(x_pos, y_pos))
            .collect();
        if closed {
            painter.add(Shape::closed_line(points, self.stroke));
        } else {
            painter.add(Shape::line(points, self.stroke));
        }
    }

    fn rect(&self, painter: &Painter, x0: f32, y0: f32, x1: f32, y1: f32, rounding: f32) {
        let cr = CornerRadius::same(f32_to_u8_clamped(rounding * self.side));
        painter.rect_stroke(
            self.rect_of(x0, y0, x1, y1),
            cr,
            self.stroke,
            StrokeKind::Middle,
        );
    }

    const fn rect_of(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.point(x0, y0), self.point(x1, y1))
    }
}

impl IconId {
    /// Returns a `&'static` reference to this variant for use with [`craft_ui_contract::primitives::IconSpec`].
    #[must_use]
    pub const fn as_static(self) -> &'static Self {
        match self {
            Self::Atom => &Self::Atom,
            Self::BellCurve => &Self::BellCurve,
            Self::Bluetooth => &Self::Bluetooth,
            Self::ChevronDown => &Self::ChevronDown,
            Self::Close => &Self::Close,
            Self::Console => &Self::Console,
            Self::Cpu => &Self::Cpu,
            Self::Crosshair => &Self::Crosshair,
            Self::Curve => &Self::Curve,
            Self::Docs => &Self::Docs,
            Self::Focus => &Self::Focus,
            Self::Gps => &Self::Gps,
            Self::Grid => &Self::Grid,
            Self::Info => &Self::Info,
            Self::Inspector => &Self::Inspector,
            Self::Layers => &Self::Layers,
            Self::Library => &Self::Library,
            Self::LineChart => &Self::LineChart,
            Self::Log => &Self::Log,
            Self::Map => &Self::Map,
            Self::Measure => &Self::Measure,
            Self::MoreHorizontal => &Self::MoreHorizontal,
            Self::Network => &Self::Network,
            Self::PeakMarker => &Self::PeakMarker,
            Self::Play => &Self::Play,
            Self::Plus => &Self::Plus,
            Self::Pulse => &Self::Pulse,
            Self::RangeBrackets => &Self::RangeBrackets,
            Self::Reset => &Self::Reset,
            Self::Ruler => &Self::Ruler,
            Self::Search => &Self::Search,
            Self::Settings => &Self::Settings,
            Self::Stop => &Self::Stop,
            Self::Usb => &Self::Usb,
            Self::Waveform => &Self::Waveform,
            Self::Waves => &Self::Waves,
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

fn f32_to_u8_clamped(val: f32) -> u8 {
    let clamped = val.round().clamp(0.0, 255.0);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

/// Computes a centered square [`Rect`] of side `size` clamped to fit inside `outer`.
#[must_use]
pub fn icon_rect_in(outer: Rect, size: f32) -> Rect {
    Rect::from_center_size(
        outer.center(),
        Vec2::splat(size.min(outer.width()).min(outer.height())),
    )
}

fn paint_chrome_icon(canvas: &Canvas, painter: &Painter, icon: ChromeIcon) {
    match icon {
        ChromeIcon::Library => {
            canvas.rect(painter, 0.10, 0.16, 0.30, 0.84, 0.04);
            canvas.rect(painter, 0.36, 0.16, 0.56, 0.84, 0.04);
            canvas.poly(
                painter,
                &[(0.64, 0.18), (0.82, 0.15), (0.92, 0.82), (0.74, 0.85)],
                true,
            );
        }
        ChromeIcon::Crosshair => {
            canvas.circle(painter, 0.50, 0.50, 0.14);
            canvas.circle(painter, 0.50, 0.50, 0.38);
            canvas.line(painter, 0.50, 0.06, 0.50, 0.22);
            canvas.line(painter, 0.50, 0.78, 0.50, 0.94);
            canvas.line(painter, 0.06, 0.50, 0.22, 0.50);
            canvas.line(painter, 0.78, 0.50, 0.94, 0.50);
        }
        ChromeIcon::Docs => {
            canvas.poly(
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
            canvas.poly(painter, &[(0.60, 0.10), (0.60, 0.32), (0.82, 0.32)], false);
            canvas.line(painter, 0.32, 0.52, 0.68, 0.52);
            canvas.line(painter, 0.32, 0.68, 0.68, 0.68);
        }
        ChromeIcon::Settings => {
            canvas.circle(painter, 0.50, 0.50, 0.18);
            canvas.circle(painter, 0.50, 0.50, 0.34);
            for idx in 0..8_u8 {
                let angle = f32::from(idx) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                canvas.line(
                    painter,
                    0.34_f32.mul_add(cos, 0.50),
                    0.34_f32.mul_add(sin, 0.50),
                    0.46_f32.mul_add(cos, 0.50),
                    0.46_f32.mul_add(sin, 0.50),
                );
            }
        }
        ChromeIcon::Focus => {
            canvas.poly(painter, &[(0.12, 0.34), (0.12, 0.12), (0.34, 0.12)], false);
            canvas.poly(painter, &[(0.66, 0.12), (0.88, 0.12), (0.88, 0.34)], false);
            canvas.poly(painter, &[(0.88, 0.66), (0.88, 0.88), (0.66, 0.88)], false);
            canvas.poly(painter, &[(0.34, 0.88), (0.12, 0.88), (0.12, 0.66)], false);
            canvas.dot(painter, 0.50, 0.50, 0.10);
        }
        ChromeIcon::Grid => {
            canvas.rect(painter, 0.10, 0.14, 0.90, 0.86, 0.06);
            canvas.line(painter, 0.10, 0.38, 0.90, 0.38);
            canvas.line(painter, 0.10, 0.62, 0.90, 0.62);
            canvas.line(painter, 0.38, 0.14, 0.38, 0.86);
            canvas.line(painter, 0.64, 0.14, 0.64, 0.86);
            canvas.fill_rect(painter, 0.40, 0.40, 0.62, 0.60, 0.02);
        }
        other @ (ChromeIcon::Console
        | ChromeIcon::Info
        | ChromeIcon::Inspector
        | ChromeIcon::Layers
        | ChromeIcon::Log
        | ChromeIcon::Map
        | ChromeIcon::Measure) => paint_chrome_tool_icon(canvas, painter, other),
    }
}

fn paint_chrome_tool_icon(canvas: &Canvas, painter: &Painter, icon: ChromeIcon) {
    match icon {
        ChromeIcon::Map => {
            canvas.poly(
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
            canvas.line(painter, 0.36, 0.14, 0.36, 0.76);
            canvas.line(painter, 0.64, 0.24, 0.64, 0.86);
        }
        ChromeIcon::Measure => {
            canvas.circle(painter, 0.50, 0.56, 0.34);
            canvas.line(painter, 0.38, 0.12, 0.62, 0.12);
            canvas.line(painter, 0.50, 0.12, 0.50, 0.22);
            canvas.line(painter, 0.50, 0.56, 0.68, 0.40);
            canvas.dot(painter, 0.50, 0.56, 0.05);
        }
        ChromeIcon::Info => {
            canvas.circle(painter, 0.50, 0.50, 0.40);
            canvas.dot(painter, 0.50, 0.30, 0.05);
            canvas.line(painter, 0.50, 0.44, 0.50, 0.72);
        }
        ChromeIcon::Inspector => {
            canvas.line(painter, 0.12, 0.26, 0.88, 0.26);
            canvas.line(painter, 0.12, 0.50, 0.88, 0.50);
            canvas.line(painter, 0.12, 0.74, 0.88, 0.74);
            canvas.dot(painter, 0.34, 0.26, 0.08);
            canvas.dot(painter, 0.68, 0.50, 0.08);
            canvas.dot(painter, 0.44, 0.74, 0.08);
        }
        ChromeIcon::Console => {
            canvas.rect(painter, 0.10, 0.16, 0.90, 0.84, 0.08);
            canvas.poly(painter, &[(0.24, 0.36), (0.40, 0.50), (0.24, 0.64)], false);
            canvas.line(painter, 0.48, 0.64, 0.74, 0.64);
        }
        ChromeIcon::Log => {
            for y_pos in [0.24, 0.50, 0.76] {
                canvas.dot(painter, 0.18, y_pos, 0.055);
                canvas.line(painter, 0.34, y_pos, 0.86, y_pos);
            }
        }
        ChromeIcon::Layers => {
            canvas.poly(
                painter,
                &[(0.50, 0.14), (0.88, 0.34), (0.50, 0.54), (0.12, 0.34)],
                true,
            );
            canvas.poly(painter, &[(0.12, 0.54), (0.50, 0.74), (0.88, 0.54)], false);
            canvas.poly(painter, &[(0.12, 0.70), (0.50, 0.90), (0.88, 0.70)], false);
        }
        ChromeIcon::Library
        | ChromeIcon::Crosshair
        | ChromeIcon::Docs
        | ChromeIcon::Settings
        | ChromeIcon::Focus
        | ChromeIcon::Grid => {}
    }
}

fn paint_device_icon(canvas: &Canvas, painter: &Painter, icon: DeviceIcon) {
    match icon {
        DeviceIcon::Usb => {
            canvas.line(painter, 0.50, 0.14, 0.50, 0.86);
            canvas.poly(painter, &[(0.38, 0.26), (0.50, 0.14), (0.62, 0.26)], false);
            canvas.poly(painter, &[(0.50, 0.64), (0.24, 0.48), (0.24, 0.34)], false);
            canvas.poly(painter, &[(0.50, 0.54), (0.76, 0.38), (0.76, 0.28)], false);
            canvas.dot(painter, 0.24, 0.32, 0.06);
            canvas.dot(painter, 0.76, 0.26, 0.06);
            canvas.dot(painter, 0.50, 0.86, 0.07);
        }
        DeviceIcon::Bluetooth => {
            canvas.poly(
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
        DeviceIcon::Network => {
            canvas.circle(painter, 0.50, 0.50, 0.38);
            canvas.line(painter, 0.12, 0.50, 0.88, 0.50);
            canvas.line(painter, 0.50, 0.12, 0.50, 0.88);
            canvas.poly(painter, &[(0.50, 0.12), (0.32, 0.50), (0.50, 0.88)], false);
            canvas.poly(painter, &[(0.50, 0.12), (0.68, 0.50), (0.50, 0.88)], false);
        }
        DeviceIcon::Gps => {
            canvas.circle(painter, 0.50, 0.38, 0.12);
            canvas.poly(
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
        DeviceIcon::Cpu => {
            canvas.rect(painter, 0.26, 0.26, 0.74, 0.74, 0.06);
            for pos in [0.38, 0.62] {
                canvas.line(painter, pos, 0.10, pos, 0.26);
                canvas.line(painter, pos, 0.74, pos, 0.90);
                canvas.line(painter, 0.10, pos, 0.26, pos);
                canvas.line(painter, 0.74, pos, 0.90, pos);
            }
        }
    }
}

/// Paints a crisp geometric vector icon inside `rect` with `color`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: IconId, color: Color32) {
    let canvas = Canvas::new(rect, color);
    match icon {
        IconId::Library => paint_chrome_icon(&canvas, painter, ChromeIcon::Library),
        IconId::Crosshair => paint_chrome_icon(&canvas, painter, ChromeIcon::Crosshair),
        IconId::Docs => paint_chrome_icon(&canvas, painter, ChromeIcon::Docs),
        IconId::Settings => paint_chrome_icon(&canvas, painter, ChromeIcon::Settings),
        IconId::Focus => paint_chrome_icon(&canvas, painter, ChromeIcon::Focus),
        IconId::Grid => paint_chrome_icon(&canvas, painter, ChromeIcon::Grid),
        IconId::Map => paint_chrome_icon(&canvas, painter, ChromeIcon::Map),
        IconId::Measure => paint_chrome_icon(&canvas, painter, ChromeIcon::Measure),
        IconId::Info => paint_chrome_icon(&canvas, painter, ChromeIcon::Info),
        IconId::Inspector => paint_chrome_icon(&canvas, painter, ChromeIcon::Inspector),
        IconId::Console => paint_chrome_icon(&canvas, painter, ChromeIcon::Console),
        IconId::Log => paint_chrome_icon(&canvas, painter, ChromeIcon::Log),
        IconId::Layers => paint_chrome_icon(&canvas, painter, ChromeIcon::Layers),
        IconId::Usb => paint_device_icon(&canvas, painter, DeviceIcon::Usb),
        IconId::Bluetooth => paint_device_icon(&canvas, painter, DeviceIcon::Bluetooth),
        IconId::Network => paint_device_icon(&canvas, painter, DeviceIcon::Network),
        IconId::Gps => paint_device_icon(&canvas, painter, DeviceIcon::Gps),
        IconId::Cpu => paint_device_icon(&canvas, painter, DeviceIcon::Cpu),
        IconId::LineChart => paint_physics_icon(&canvas, painter, PhysicsIcon::LineChart),
        IconId::Atom => paint_physics_icon(&canvas, painter, PhysicsIcon::Atom),
        IconId::Waveform => paint_physics_icon(&canvas, painter, PhysicsIcon::Waveform),
        IconId::RangeBrackets => paint_physics_icon(&canvas, painter, PhysicsIcon::RangeBrackets),
        IconId::Ruler => paint_physics_icon(&canvas, painter, PhysicsIcon::Ruler),
        IconId::BellCurve => paint_physics_icon(&canvas, painter, PhysicsIcon::BellCurve),
        IconId::Curve => paint_physics_icon(&canvas, painter, PhysicsIcon::Curve),
        IconId::Waves => paint_physics_icon(&canvas, painter, PhysicsIcon::Waves),
        IconId::PeakMarker => paint_physics_icon(&canvas, painter, PhysicsIcon::PeakMarker),
        IconId::Pulse => paint_physics_icon(&canvas, painter, PhysicsIcon::Pulse),
        IconId::Search => {
            canvas.circle(painter, 0.42, 0.42, 0.28);
            canvas.line(painter, 0.63, 0.63, 0.88, 0.88);
        }
        IconId::Play => {
            let pts = vec![
                canvas.point(0.26, 0.16),
                canvas.point(0.84, 0.50),
                canvas.point(0.26, 0.84),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        IconId::Stop => {
            canvas.fill_rect(painter, 0.22, 0.22, 0.78, 0.78, 0.08);
        }
        IconId::Plus => {
            canvas.line(painter, 0.50, 0.16, 0.50, 0.84);
            canvas.line(painter, 0.16, 0.50, 0.84, 0.50);
        }
        IconId::Close => {
            canvas.line(painter, 0.22, 0.22, 0.78, 0.78);
            canvas.line(painter, 0.78, 0.22, 0.22, 0.78);
        }
        IconId::ChevronDown => {
            canvas.poly(painter, &[(0.20, 0.34), (0.50, 0.66), (0.80, 0.34)], false);
        }
        IconId::Reset => {
            canvas.poly(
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
            canvas.poly(painter, &[(0.16, 0.18), (0.20, 0.40), (0.42, 0.36)], false);
        }
        IconId::MoreHorizontal => {
            for x_pos in [0.22, 0.50, 0.78] {
                canvas.dot(painter, x_pos, 0.50, 0.085);
            }
        }
    }
}

fn paint_physics_icon(canvas: &Canvas, painter: &Painter, icon: PhysicsIcon) {
    match icon {
        PhysicsIcon::LineChart => {
            canvas.poly(painter, &[(0.10, 0.14), (0.10, 0.86), (0.90, 0.86)], false);
            canvas.poly(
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
        PhysicsIcon::Atom => {
            canvas.dot(painter, 0.50, 0.50, 0.09);
            canvas.circle(painter, 0.50, 0.50, 0.36);
            canvas.dot(painter, 0.86, 0.50, 0.06);
            canvas.dot(painter, 0.26, 0.22, 0.06);
        }
        PhysicsIcon::Waveform => {
            canvas.line(painter, 0.10, 0.50, 0.90, 0.50);
            canvas.poly(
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
        PhysicsIcon::RangeBrackets => {
            canvas.line(painter, 0.20, 0.14, 0.20, 0.86);
            canvas.line(painter, 0.80, 0.14, 0.80, 0.86);
            canvas.poly(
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
        PhysicsIcon::Ruler => {
            canvas.rect(painter, 0.12, 0.32, 0.88, 0.68, 0.06);
            canvas.line(painter, 0.30, 0.32, 0.30, 0.50);
            canvas.line(painter, 0.50, 0.32, 0.50, 0.56);
            canvas.line(painter, 0.70, 0.32, 0.70, 0.50);
        }
        PhysicsIcon::BellCurve => {
            canvas.poly(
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
            canvas.line(painter, 0.30, 0.50, 0.70, 0.50);
        }
        other @ (PhysicsIcon::Curve
        | PhysicsIcon::PeakMarker
        | PhysicsIcon::Pulse
        | PhysicsIcon::Waves) => paint_physics_wave_icon(canvas, painter, other),
    }
}

fn paint_physics_wave_icon(canvas: &Canvas, painter: &Painter, icon: PhysicsIcon) {
    match icon {
        PhysicsIcon::Curve => {
            canvas.poly(painter, &[(0.12, 0.14), (0.12, 0.86), (0.88, 0.86)], false);
            canvas.poly(
                painter,
                &[(0.18, 0.76), (0.32, 0.28), (0.54, 0.36), (0.84, 0.62)],
                false,
            );
        }
        PhysicsIcon::Waves => {
            canvas.poly(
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
            canvas.line(painter, 0.48, 0.20, 0.48, 0.84);
        }
        PhysicsIcon::PeakMarker => {
            canvas.poly(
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
            canvas.dot(painter, 0.50, 0.16, 0.07);
        }
        PhysicsIcon::Pulse => {
            canvas.poly(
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
        PhysicsIcon::LineChart
        | PhysicsIcon::Atom
        | PhysicsIcon::Waveform
        | PhysicsIcon::RangeBrackets
        | PhysicsIcon::Ruler
        | PhysicsIcon::BellCurve => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_icons_paint_without_panicking() {
        let ctx = eframe::egui::Context::default();
        let all = [
            IconId::Atom,
            IconId::BellCurve,
            IconId::Bluetooth,
            IconId::ChevronDown,
            IconId::Close,
            IconId::Console,
            IconId::Cpu,
            IconId::Crosshair,
            IconId::Curve,
            IconId::Docs,
            IconId::Focus,
            IconId::Gps,
            IconId::Grid,
            IconId::Info,
            IconId::Inspector,
            IconId::Layers,
            IconId::Library,
            IconId::LineChart,
            IconId::Log,
            IconId::Map,
            IconId::Measure,
            IconId::MoreHorizontal,
            IconId::Network,
            IconId::PeakMarker,
            IconId::Play,
            IconId::Plus,
            IconId::Pulse,
            IconId::RangeBrackets,
            IconId::Reset,
            IconId::Ruler,
            IconId::Search,
            IconId::Settings,
            IconId::Stop,
            IconId::Usb,
            IconId::Waveform,
            IconId::Waves,
        ];
        let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            let outer = Rect::from_min_size(Pos2::ZERO, Vec2::new(32.0, 24.0));
            let inner = icon_rect_in(outer, 16.0);
            assert_eq!(inner.size(), Vec2::splat(16.0));
            for icon in all {
                drop(icon.spec());
                paint_icon(ui.painter(), inner, icon, Color32::WHITE);
            }
        });
        output.textures_delta.clear();
    }
}
