//! Semantic design tokens and WCAG 2.1 contrast utilities.

use egui::Color32;
use serde::{Deserialize, Serialize};

use crate::palettes::{
    Brightness, STATUS_ERROR, STATUS_SUCCESS, STATUS_WARNING, Scheme, raw_palette, rgb,
};

/// Accent and selection colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColors {
    pub accent: Color32,
    pub strong: Color32,
    pub selected: Color32,
}

/// Semantic color tokens grouped by visual role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTokens {
    pub surface: SurfaceColors,
    pub line: LineColors,
    pub text: TextColors,
    pub accent: AccentColors,
    pub status: StatusColors,
    pub state: StateColors,
}

/// UI spacing and chrome density preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    /// Tighter chrome heights, padding, and control spacing for high information density.
    Compact,
    /// Standard Craft spacing and chrome heights.
    #[default]
    Comfortable,
}

/// Stroke and hairline colors for borders, edges, dividers, and grips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColors {
    pub border: Color32,
    pub field_edge: Color32,
    pub button_edge: Color32,
    pub divider: Color32,
    pub grip: Color32,
}

/// Corner radii and stroke thickness tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeTokens {
    pub control_radius: f32,
    pub floating_radius: f32,
    pub panel_radius: f32,
    pub stroke_width: f32,
}

/// Layout dimension, spacing, and padding tokens in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizeTokens {
    pub control_height: f32,
    pub menu_bar_height: f32,
    pub bar_height: f32,
    pub status_height: f32,
    pub rail_width: f32,
    pub tab_height: f32,
    pub splitter_width: f32,
    pub gap_xs: f32,
    pub gap_sm: f32,
    pub gap_md: f32,
    pub gap_lg: f32,
    pub pad_sm: f32,
    pub pad_md: f32,
}

/// Interactive state fill colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateColors {
    pub hover: Color32,
    pub pressed: Color32,
}

/// Semantic status indicator colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusColors {
    pub info: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
}

/// Surface background colors across chrome, panels, canvases, and controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceColors {
    pub chrome: Color32,
    pub panel: Color32,
    pub darker: Color32,
    pub canvas: Color32,
    pub field: Color32,
    pub button: Color32,
    pub shade: Color32,
}

/// Foreground text colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextColors {
    pub primary: Color32,
    pub muted: Color32,
    pub disabled: Color32,
    pub on_accent: Color32,
}

/// Complete resolved design token set for the active Craft theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub scheme: Scheme,
    pub brightness: Brightness,
    pub density: Density,
    pub dark_mode: bool,
    pub colors: ColorTokens,
    pub shape: ShapeTokens,
    pub size: SizeTokens,
    pub typography: TypeTokens,
}

/// Typography size scale in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeTokens {
    pub body: f32,
    pub small: f32,
    pub heading: f32,
    pub mono: f32,
}

/// Compute the WCAG 2.1 contrast ratio between two colors in `[1.0, 21.0]`.
#[must_use]
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Pick the highest-contrast foreground color (white or dark ink) for text placed on `bg`.
#[must_use]
pub(crate) fn readable_on(bg: Color32) -> Color32 {
    const DARK_INK: Color32 = Color32::from_rgb(0x18, 0x19, 0x1b);
    if contrast_ratio(Color32::WHITE, bg) >= contrast_ratio(DARK_INK, bg) {
        Color32::WHITE
    } else {
        DARK_INK
    }
}

/// Compute the WCAG 2.1 relative luminance of an sRGB color in `[0.0, 1.0]`.
#[must_use]
pub fn relative_luminance(color: Color32) -> f32 {
    fn linearize(channel: u8) -> f32 {
        let s = f32::from(channel) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    let [r, g, b, _] = color.to_srgba_unmultiplied();
    0.0722f32.mul_add(
        linearize(b),
        0.2126f32.mul_add(linearize(r), 0.7152 * linearize(g)),
    )
}

/// Resolve a complete [`Tokens`] set for the given [`Scheme`] and [`Brightness`]
/// using [`Density::Comfortable`].
#[must_use]
pub fn resolve_tokens(scheme: Scheme, brightness: Brightness) -> Tokens {
    resolve_tokens_with_density(scheme, brightness, Density::Comfortable)
}

/// Resolve a complete [`Tokens`] set for the given [`Scheme`], [`Brightness`], and [`Density`].
#[must_use]
pub fn resolve_tokens_with_density(
    scheme: Scheme,
    brightness: Brightness,
    density: Density,
) -> Tokens {
    let p = raw_palette(scheme, brightness);
    let accent = rgb(p.accent);

    Tokens {
        scheme,
        brightness,
        density,
        dark_mode: brightness.is_dark(),
        colors: ColorTokens {
            surface: SurfaceColors {
                chrome: rgb(p.chrome),
                panel: rgb(p.panel),
                darker: rgb(p.darker),
                canvas: rgb(p.canvas),
                field: rgb(p.field),
                button: rgb(p.button),
                shade: rgb(p.shade),
            },
            line: LineColors {
                border: rgb(p.border),
                field_edge: rgb(p.field_edge),
                button_edge: rgb(p.button_edge),
                divider: rgb(p.divider),
                grip: rgb(p.button_edge),
            },
            text: TextColors {
                primary: rgb(p.text),
                muted: rgb(p.muted),
                disabled: rgb(p.disabled),
                on_accent: readable_on(accent),
            },
            accent: AccentColors {
                accent,
                strong: rgb(p.strong),
                selected: rgb(p.selected),
            },
            status: StatusColors {
                info: accent,
                success: rgb(STATUS_SUCCESS),
                warning: rgb(STATUS_WARNING),
                error: rgb(STATUS_ERROR),
            },
            state: StateColors {
                hover: rgb(p.hover),
                pressed: rgb(p.pressed),
            },
        },
        shape: ShapeTokens::for_scheme(scheme),
        size: SizeTokens::for_density(density),
        typography: TypeTokens::default(),
    }
}

impl Density {
    /// All density options in canonical UI order.
    pub const ALL: [Self; 2] = [Self::Compact, Self::Comfortable];

    /// Human-readable label for settings UI controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
        }
    }

    /// Lowercase persistence identifier.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Comfortable => "comfortable",
        }
    }
}

impl ShapeTokens {
    /// Resolve corner radii and stroke width for a [`Scheme`].
    #[must_use]
    pub const fn for_scheme(scheme: Scheme) -> Self {
        let (control_radius, floating_radius, panel_radius) = scheme.radii();
        Self {
            control_radius,
            floating_radius,
            panel_radius,
            stroke_width: 1.0,
        }
    }
}

impl SizeTokens {
    /// Resolve layout dimensions, spacing, and padding for a [`Density`] preset.
    #[must_use]
    pub const fn for_density(density: Density) -> Self {
        match density {
            Density::Compact => Self {
                control_height: 20.0,
                menu_bar_height: 24.0,
                bar_height: 32.0,
                status_height: 22.0,
                rail_width: 36.0,
                tab_height: 24.0,
                splitter_width: 4.0,
                gap_xs: 3.0,
                gap_sm: 5.0,
                gap_md: 6.0,
                gap_lg: 10.0,
                pad_sm: 4.0,
                pad_md: 8.0,
            },
            Density::Comfortable => Self {
                control_height: 24.0,
                menu_bar_height: 26.0,
                bar_height: 36.0,
                status_height: 24.0,
                rail_width: 40.0,
                tab_height: 28.0,
                splitter_width: 4.0,
                gap_xs: 4.0,
                gap_sm: 6.0,
                gap_md: 8.0,
                gap_lg: 12.0,
                pad_sm: 6.0,
                pad_md: 10.0,
            },
        }
    }
}

impl Default for SizeTokens {
    fn default() -> Self {
        Self::for_density(Density::Comfortable)
    }
}

impl Tokens {
    /// Return a copy of `self` with [`SizeTokens`] updated for `density`.
    #[must_use]
    pub const fn with_density(mut self, density: Density) -> Self {
        self.density = density;
        self.size = SizeTokens::for_density(density);
        self
    }
}

impl TypeTokens {
    /// Default base body font size.
    pub const DEFAULT_BASE: f32 = 13.5;

    /// Derive a harmonious typography scale from a base `font_size`.
    #[must_use]
    pub fn from_base(font_size: f32) -> Self {
        let safe_size = if font_size.is_finite() {
            font_size
        } else {
            Self::DEFAULT_BASE
        };
        let body = safe_size.clamp(8.0, 48.0);
        Self {
            body,
            small: (body - 2.0).max(8.0),
            heading: body + 3.0,
            mono: (body - 0.5).max(8.0),
        }
    }
}

impl Default for TypeTokens {
    fn default() -> Self {
        Self::from_base(Self::DEFAULT_BASE)
    }
}
