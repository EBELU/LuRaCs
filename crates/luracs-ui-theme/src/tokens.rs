//! Semantic design tokens and WCAG 2.1 contrast utilities.
//!
//! Resolves [`Scheme`], [`Brightness`], and [`Density`] into self-contained [`Tokens`]
//! (colors, corner radii, logical-point layout metrics, and typography scales).

use egui::Color32;
use serde::{Deserialize, Serialize};

use crate::palettes::{
    Brightness, STATUS_ERROR, STATUS_SUCCESS, STATUS_WARNING, Scheme, raw_palette, rgb,
};

/// Accent and selection colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColors {
    /// Primary brand/focus accent color used for active indicators and links.
    pub accent: Color32,
    /// Emphasized accent shade used for pressed borders and high-contrast highlights.
    pub strong: Color32,
    /// Tinted fill color for selected rows, tabs, and text selections.
    pub selected: Color32,
}

/// Semantic color tokens grouped by visual role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTokens {
    /// Background surface fills across chrome, panels, canvases, and controls.
    pub surface: SurfaceColors,
    /// Stroke and hairline colors for borders, edges, dividers, and grips.
    pub line: LineColors,
    /// Foreground text colors across primary, muted, disabled, and on-accent roles.
    pub text: TextColors,
    /// Brand accent, strong emphasis, and selection colors.
    pub accent: AccentColors,
    /// Semantic status indicator colors (info, success, warning, error).
    pub status: StatusColors,
    /// Interactive hover and pressed state fill colors.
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
    /// Outer panel, window, and card border color.
    pub border: Color32,
    /// Hairline outline color for text and numeric input fields.
    pub field_edge: Color32,
    /// Outline color for inactive buttons and segmented controls.
    pub button_edge: Color32,
    /// Subtle hairline color for internal section and toolbar dividers.
    pub divider: Color32,
    /// Drag-handle and splitter grip indicator color.
    pub grip: Color32,
}

/// Corner radii and stroke thickness tokens in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeTokens {
    /// Corner radius (`pt`) for inline controls such as buttons, inputs, and chips.
    pub control_radius: f32,
    /// Corner radius (`pt`) for floating windows, menus, and popups.
    pub floating_radius: f32,
    /// Corner radius (`pt`) for docked panels (always `0.0` in Craft).
    pub panel_radius: f32,
    /// Default hairline stroke width (`pt`) for borders and widget outlines.
    pub stroke_width: f32,
}

/// Layout dimension, spacing, and padding tokens in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizeTokens {
    /// Standard single-row control height (`pt`) for buttons and input fields.
    pub control_height: f32,
    /// Top menu bar height (`pt`).
    pub menu_bar_height: f32,
    /// Primary toolbar height (`pt`).
    pub bar_height: f32,
    /// Bottom status bar height (`pt`).
    pub status_height: f32,
    /// Vertical activity rail width (`pt`).
    pub rail_width: f32,
    /// Dock and strip tab bar height (`pt`).
    pub tab_height: f32,
    /// Dock split resize gutter thickness (`pt`).
    pub splitter_width: f32,
    /// Extra-small spacing gap (`pt`) between tightly coupled elements.
    pub gap_xs: f32,
    /// Small spacing gap (`pt`) used as default `egui` item spacing.
    pub gap_sm: f32,
    /// Medium spacing gap (`pt`) between sibling groups.
    pub gap_md: f32,
    /// Large spacing gap (`pt`) between distinct sections.
    pub gap_lg: f32,
    /// Small container padding (`pt`) used for menus and compact frames.
    pub pad_sm: f32,
    /// Medium container padding (`pt`) used for panels, windows, and button horizontal padding.
    pub pad_md: f32,
}

/// Interactive state fill colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateColors {
    /// Background fill when a control is hovered or open.
    pub hover: Color32,
    /// Background fill while a control is actively pressed.
    pub pressed: Color32,
}

/// Semantic status indicator colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusColors {
    /// Informational status tint (mirrors [`AccentColors::accent`]).
    pub info: Color32,
    /// Positive / healthy status color.
    pub success: Color32,
    /// Caution / degraded status color.
    pub warning: Color32,
    /// Error / failure status color.
    pub error: Color32,
}

/// Surface background colors across chrome, panels, canvases, and controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceColors {
    /// Outer workbench chrome fill (rails, tab strips, and toolbars).
    pub chrome: Color32,
    /// Primary docked panel and window background fill.
    pub panel: Color32,
    /// Recessed background fill for subtle alternating rows and headers.
    pub darker: Color32,
    /// Workspace canvas backdrop behind plots or documents.
    pub canvas: Color32,
    /// Background fill for editable text and numeric fields.
    pub field: Color32,
    /// Inactive button surface fill.
    pub button: Color32,
    /// Deepest shade fill used for inset tracks and subtle depth separation.
    pub shade: Color32,
}

/// Foreground text colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextColors {
    /// Primary high-contrast body and label text color.
    pub primary: Color32,
    /// Secondary subdued text color for captions, units, and hints.
    pub muted: Color32,
    /// Low-emphasis text color for disabled controls.
    pub disabled: Color32,
    /// High-contrast foreground color guaranteed legible over [`AccentColors::accent`].
    pub on_accent: Color32,
}

/// Complete resolved design token set for the active Craft theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    /// Visual scheme controlling surface layering and corner radius scale.
    pub scheme: Scheme,
    /// Brightness tone selected from the scheme's four-step scale.
    pub brightness: Brightness,
    /// Active UI spacing and chrome density preset.
    pub density: Density,
    /// Whether the active palette represents a dark UI mode.
    pub dark_mode: bool,
    /// Semantic color tokens for surfaces, lines, text, accents, status, and states.
    pub colors: ColorTokens,
    /// Corner radius and stroke thickness tokens.
    pub shape: ShapeTokens,
    /// Density-scaled layout dimension, spacing, and padding tokens.
    pub size: SizeTokens,
    /// Proportional and monospace font size scale.
    pub typography: TypeTokens,
}

/// Typography size scale in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeTokens {
    /// Base proportional body and button font size (`pt`).
    pub body: f32,
    /// Secondary caption and metadata font size (`pt`).
    pub small: f32,
    /// Section and dialog heading font size (`pt`).
    pub heading: f32,
    /// Monospace font size (`pt`) for numeric readouts and code.
    pub mono: f32,
}

/// Computes the WCAG 2.1 contrast ratio between two colors in `[1.0, 21.0]`.
///
/// # Examples
///
/// ```
/// use egui::Color32;
/// use luracs_ui_theme::contrast_ratio;
///
/// let ratio = contrast_ratio(Color32::BLACK, Color32::WHITE);
/// assert!((ratio - 21.0).abs() < 1e-3);
/// ```
#[must_use]
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Picks the highest-contrast foreground color (white or dark ink) for text placed on `bg`.
#[must_use]
pub(crate) fn readable_on(bg: Color32) -> Color32 {
    const DARK_INK: Color32 = Color32::from_rgb(0x18, 0x19, 0x1b);
    // NOTE: Prefer white on ties so mid-tone saturated accents keep crisp light labels.
    if contrast_ratio(Color32::WHITE, bg) >= contrast_ratio(DARK_INK, bg) {
        Color32::WHITE
    } else {
        DARK_INK
    }
}

/// Computes the WCAG 2.1 relative luminance of an sRGB color in `[0.0, 1.0]`.
#[must_use]
pub fn relative_luminance(color: Color32) -> f32 {
    fn linearize(channel: u8) -> f32 {
        let s = f32::from(channel) / 255.0;
        // NOTE: Exact sRGB EOTF breakpoint (0.04045) per WCAG 2.1 / IEC 61966-2-1.
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    let [r, g, b, _] = color.to_srgba_unmultiplied();
    // Rec. 709 / sRGB luminance coefficients.
    0.0722f32.mul_add(
        linearize(b),
        0.2126f32.mul_add(linearize(r), 0.7152 * linearize(g)),
    )
}

/// Resolves a complete [`Tokens`] set for the given [`Scheme`] and [`Brightness`]
/// using [`Density::Comfortable`].
///
/// # Examples
///
/// ```
/// use luracs_ui_theme::{Brightness, Scheme, contrast_ratio, resolve_tokens};
///
/// let tokens = resolve_tokens(Scheme::Quiet, Brightness::Light);
/// assert!(!tokens.dark_mode);
/// assert!(contrast_ratio(tokens.colors.text.primary, tokens.colors.surface.panel) >= 4.5);
/// ```
#[must_use]
pub fn resolve_tokens(scheme: Scheme, brightness: Brightness) -> Tokens {
    resolve_tokens_with_density(scheme, brightness, Density::Comfortable)
}

/// Resolves a complete [`Tokens`] set for the given [`Scheme`], [`Brightness`], and [`Density`].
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

    /// Returns the human-readable label for settings UI controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
        }
    }

    /// Returns the lowercase persistence identifier.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Comfortable => "comfortable",
        }
    }
}

impl ShapeTokens {
    /// Resolves corner radii and stroke width for a [`Scheme`].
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
    /// Resolves layout dimensions, spacing, and padding for a [`Density`] preset.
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
    /// Returns a copy of `self` with [`SizeTokens`] updated for `density`.
    #[must_use]
    pub const fn with_density(mut self, density: Density) -> Self {
        self.density = density;
        self.size = SizeTokens::for_density(density);
        self
    }
}

impl TypeTokens {
    /// Default base body font size (`pt`).
    pub const DEFAULT_BASE: f32 = 13.5;

    /// Derives a harmonious typography scale from a base `font_size` in logical points.
    #[must_use]
    pub fn from_base(font_size: f32) -> Self {
        // INVARIANT: Guard against NaN/Inf from persisted settings and clamp to readable bounds.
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
