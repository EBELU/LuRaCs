//! Lucide-backed vector icons for `LuRaCs` scientific instrumentation and workbench UI.
//!
//! Backed by a subset of the `egui`-agnostic [`lucide_icons`] font (containing only
//! the glyphs referenced by [`IconId`], regenerated via `scripts/subset_lucide.py`,
//! matching `craft-ui`'s default icon set and `luracs-mobile`'s `@lucide/svelte`). Implements
//! [`craft_ui_contract::primitives::Glyph`] so domain icons can be passed directly into
//! `craft-ui-widgets` and `craft-ui-panels` components as [`craft_ui_contract::primitives::IconSpec`].

use craft_ui_contract::contract::{MemoKey, MemoProps};
use craft_ui_contract::primitives::{Glyph, IconSpec};
use craft_ui_contract::style::UiTokens;
use eframe::egui::{Align2, Color32, FontData, FontFamily, FontId, Painter, Rect, Vec2};

pub use lucide_icons::Icon as LucideIcon;

/// Named `egui` [`FontFamily`] registered by [`crate::theme_egui::install_ui_fonts`] for Lucide glyphs.
pub const LUCIDE_FONT_FAMILY: &str = "lucide";

/// Subsetted Lucide TrueType font bytes covering every [`IconId`] variant.
///
/// Regenerate with `python3 scripts/subset_lucide.py` whenever a new [`IconId`] variant is added.
const LUCIDE_SUBSET_FONT_BYTES: &[u8] = include_bytes!("../../assets/lucide-subset.ttf");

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
    /// 3×3 grid glyph.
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
    /// Peak marker pin glyph.
    PeakMarker,
    /// Right-pointing play triangle glyph.
    Play,
    /// Plus (`+`) add glyph.
    Plus,
    /// Pulse / activity trace glyph.
    Pulse,
    /// Square range brackets glyph.
    RangeBrackets,
    /// Circular reset / reload arrow glyph.
    Reset,
    /// Graduated ruler / calibration glyph.
    Ruler,
    /// Magnifying glass search glyph.
    Search,
    /// Gear settings glyph.
    Settings,
    /// Stop square glyph.
    Stop,
    /// USB trident connector glyph.
    Usb,
    /// Oscilloscope waveform glyph.
    Waveform,
    /// Stacked horizontal waves glyph.
    Waves,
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

    /// Maps this semantic domain icon to its underlying [`LucideIcon`] glyph.
    #[must_use]
    pub const fn lucide(self) -> LucideIcon {
        match self {
            Self::Atom => LucideIcon::Atom,
            Self::BellCurve => LucideIcon::ChartBellCurve,
            Self::Bluetooth => LucideIcon::Bluetooth,
            Self::ChevronDown => LucideIcon::ChevronDown,
            Self::Close => LucideIcon::X,
            Self::Console => LucideIcon::Terminal,
            Self::Cpu => LucideIcon::Cpu,
            Self::Crosshair => LucideIcon::Crosshair,
            Self::Curve => LucideIcon::ChartSpline,
            Self::Docs => LucideIcon::FileText,
            Self::Focus => LucideIcon::Focus,
            Self::Gps => LucideIcon::Satellite,
            Self::Grid => LucideIcon::Grid3x3,
            Self::Info => LucideIcon::Info,
            Self::Inspector => LucideIcon::SlidersHorizontal,
            Self::Layers => LucideIcon::Layers,
            Self::Library => LucideIcon::Library,
            Self::LineChart => LucideIcon::ChartLine,
            Self::Log => LucideIcon::ScrollText,
            Self::Map => LucideIcon::Map,
            Self::Measure => LucideIcon::Timer,
            Self::MoreHorizontal => LucideIcon::Ellipsis,
            Self::Network => LucideIcon::Globe,
            Self::PeakMarker => LucideIcon::MapPin,
            Self::Play => LucideIcon::Play,
            Self::Plus => LucideIcon::Plus,
            Self::Pulse => LucideIcon::Activity,
            Self::RangeBrackets => LucideIcon::Brackets,
            Self::Reset => LucideIcon::RotateCcw,
            Self::Ruler => LucideIcon::Ruler,
            Self::Search => LucideIcon::Search,
            Self::Settings => LucideIcon::Settings,
            Self::Stop => LucideIcon::Square,
            Self::Usb => LucideIcon::Usb,
            Self::Waveform => LucideIcon::AudioWaveform,
            Self::Waves => LucideIcon::Waves,
        }
    }

    /// Wraps this icon as a [`craft_ui_contract::primitives::IconSpec`] for `craft-ui-*` widgets.
    #[must_use]
    pub fn spec(self) -> IconSpec<'static> {
        IconSpec::glyph(self.as_static())
    }

    /// Returns the Unicode Private Use Area codepoint for this icon in the Lucide font.
    #[must_use]
    pub fn unicode(self) -> char {
        char::from(self.lucide())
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

/// Returns the embedded Lucide TrueType [`FontData`] for registration in `egui`.
#[must_use]
pub fn lucide_font_data() -> FontData {
    FontData::from_static(LUCIDE_SUBSET_FONT_BYTES)
}

/// Paints a crisp Lucide glyph for `icon` centered inside `rect` in `color`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: IconId, color: Color32) {
    paint_lucide_icon(painter, rect, icon.lucide(), color);
}

/// Paints any [`LucideIcon`] glyph centered inside `rect` in `color`.
pub fn paint_lucide_icon(painter: &Painter, rect: Rect, icon: LucideIcon, color: Color32) {
    let side = rect.width().min(rect.height());
    if side < 1.0 {
        return;
    }
    let glyph = char::from(icon);
    let mut buf = [0_u8; 4];
    let text = glyph.encode_utf8(&mut buf);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::new(side, FontFamily::Name(LUCIDE_FONT_FAMILY.into())),
        color,
    );
}

#[cfg(test)]
mod tests {
    use eframe::egui::Pos2;

    use super::*;
    use crate::theme_egui::{UiFont, install_ui_fonts};

    #[test]
    fn all_icons_paint_without_panicking() {
        let ctx = eframe::egui::Context::default();
        install_ui_fonts(&ctx, UiFont::Inter);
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
                assert_ne!(icon.unicode(), '\0');
                drop(icon.spec());
                paint_icon(ui.painter(), inner, icon, Color32::WHITE);
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn lucide_font_is_registered_in_ui_font_stack() {
        let ctx = eframe::egui::Context::default();
        install_ui_fonts(&ctx, UiFont::Inter);
        let mut has_lucide = false;
        let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            has_lucide = ui.fonts(|fonts| {
                fonts
                    .families()
                    .contains(&FontFamily::Name(LUCIDE_FONT_FAMILY.into()))
            });
        });
        output.textures_delta.clear();
        assert!(has_lucide, "expected `lucide` font family to be installed");
    }

    #[test]
    fn lucide_subset_contains_all_icon_id_glyphs() {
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
        let ctx = eframe::egui::Context::default();
        install_ui_fonts(&ctx, UiFont::Inter);
        let mut missing = Vec::new();
        let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            let font_id = FontId::new(16.0, FontFamily::Name(LUCIDE_FONT_FAMILY.into()));
            ui.fonts_mut(|fonts| {
                for icon in all {
                    let ch = icon.unicode();
                    let glyph = fonts.layout_no_wrap(ch.to_string(), font_id.clone(), Color32::WHITE);
                    if glyph.rows.is_empty() || glyph.rect.width() <= 0.0 {
                        missing.push(icon);
                    }
                }
            });
        });
        output.textures_delta.clear();
        assert!(
            missing.is_empty(),
            "lucide-subset.ttf is missing glyphs for {missing:?}; re-run `python3 scripts/subset_lucide.py`"
        );
    }
}
