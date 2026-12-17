//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}`, `luracs_core::theme`,
//! and [`craft_theme::Resolved`].
//!
//! Translates [`craft_theme::Resolved`] tokens into zero-shadow [`egui::Visuals`], Craft spacing,
//! thin scrollbars, and cached [`Tokens`] in `egui::Context` temporary storage.

use craft_theme::{Appearance, Contrast, Mode, Resolved, Rgba, Size, TextSize, ThemeDef};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Id, Margin, Stroke as EguiStroke, TextStyle, Theme,
    ThemePreference, Visuals, epaint::Shadow, style::ScrollStyle,
};
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, Variant};
use luracs_domain::{Color, Stroke};
use serde::{Deserialize, Serialize};

/// Converts a [`craft_theme::Rgba`] into an [`egui::Color32`].
#[must_use]
pub fn rgba_to_color32(rgba: Rgba) -> Color32 {
    let [r, g, b, a] = rgba.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Converts an [`egui::Color32`] into a [`craft_theme::Rgba`].
#[must_use]
pub fn color32_to_rgba(color: Color32) -> Rgba {
    Rgba::from(color)
}

/// The four Craft brightness tones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Brightness {
    /// The darkest tone.
    Dark,
    /// The medium dark tone (default).
    #[default]
    MediumDark,
    /// The medium light tone.
    MediumLight,
    /// The lightest tone.
    Light,
}

impl Brightness {
    /// All four brightness tones in dark-to-light order.
    pub const ALL: [Self; 4] = [Self::Dark, Self::MediumDark, Self::MediumLight, Self::Light];

    /// Returns `true` when this brightness tone is a dark UI mode.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::MediumDark)
    }

    /// Returns the human-readable label for UI pickers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::MediumDark => "Medium Dark",
            Self::MediumLight => "Medium Light",
            Self::Light => "Light",
        }
    }

    /// Maps this brightness tone to its [`craft_theme::Mode`].
    #[must_use]
    pub const fn to_craft_mode(self) -> Mode {
        if self.is_dark() {
            Mode::Dark
        } else {
            Mode::Light
        }
    }
}

/// Visual scheme controlling surface layering and corner radius scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    /// Separate flat chrome and panel surfaces with crisp 4 / 8 / 0 px radii.
    #[default]
    Flat,
    /// Shared chrome surface, inset fields, and softer 8 / 14 / 0 px radii.
    Quiet,
}

impl Scheme {
    /// All supported schemes in display order.
    pub const ALL: [Self; 2] = [Self::Flat, Self::Quiet];

    /// Returns the human-readable label for UI pickers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Quiet => "Quiet",
        }
    }

    /// Returns the corner radius tuple `(control_radius, floating_radius, panel_radius)` in
    /// logical points.
    #[must_use]
    pub const fn radii(self) -> (f32, f32, f32) {
        match self {
            Self::Flat => (4.0, 8.0, 0.0),
            Self::Quiet => (8.0, 14.0, 0.0),
        }
    }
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

    /// Maps this density preset to its [`craft_theme::Size`].
    #[must_use]
    pub const fn to_craft_size(self) -> Size {
        match self {
            Self::Compact => Size::Compact,
            Self::Comfortable => Size::Comfortable,
        }
    }
}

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
    /// Informational status tint.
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

impl TypeTokens {
    /// Default base body font size (`pt`).
    pub const DEFAULT_BASE: f32 = 13.5;

    /// Derives a harmonious typography scale from a base `font_size` in logical points.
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

/// Complete resolved design token set cached on `egui::Context` for `LuRaCs` views and plots.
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

impl Tokens {
    /// Adapts a [`craft_theme::Resolved`] token set into `LuRaCs` [`Tokens`].
    #[must_use]
    pub fn from_resolved(resolved: &Resolved, scheme: Scheme, density: Density) -> Self {
        let dark_mode = resolved.variant_used == Mode::Dark;
        let brightness = if dark_mode {
            Brightness::MediumDark
        } else {
            Brightness::Light
        };
        Self::from_resolved_with_brightness(resolved, scheme, brightness, density)
    }

    /// Adapts a [`craft_theme::Resolved`] token set with an explicit [`Brightness`] tag.
    #[must_use]
    pub fn from_resolved_with_brightness(
        resolved: &Resolved,
        scheme: Scheme,
        brightness: Brightness,
        density: Density,
    ) -> Self {
        let c = &resolved.tokens.color;
        let dark_mode = resolved.variant_used == Mode::Dark;
        let panel = rgba_to_color32(c.surface.panel);
        let chrome = match scheme {
            Scheme::Flat => rgba_to_color32(c.surface.chrome),
            Scheme::Quiet => panel,
        };
        let darker = rgba_to_color32(c.surface.background);
        let field = rgba_to_color32(c.surface.sunken);
        let button = rgba_to_color32(c.surface.control);
        let accent = rgba_to_color32(c.accent.solid);

        Self {
            scheme,
            brightness,
            density,
            dark_mode,
            colors: ColorTokens {
                surface: SurfaceColors {
                    chrome,
                    panel,
                    darker,
                    canvas: rgba_to_color32(c.surface.canvas),
                    field,
                    button,
                    shade: rgba_to_color32(c.surface.sunken),
                },
                line: LineColors {
                    border: rgba_to_color32(c.line.border),
                    field_edge: rgba_to_color32(c.line.control_edge),
                    button_edge: rgba_to_color32(c.line.outline),
                    divider: rgba_to_color32(c.line.divider),
                    grip: rgba_to_color32(c.line.grip),
                },
                text: TextColors {
                    primary: rgba_to_color32(c.text.normal),
                    muted: rgba_to_color32(c.text.muted),
                    disabled: rgba_to_color32(c.text.disabled),
                    on_accent: rgba_to_color32(c.text.on_accent),
                },
                accent: AccentColors {
                    accent,
                    strong: rgba_to_color32(c.accent.strong),
                    selected: rgba_to_color32(c.state.selected),
                },
                status: StatusColors {
                    info: rgba_to_color32(c.status.info.fg),
                    success: rgba_to_color32(c.status.good.fg),
                    warning: rgba_to_color32(c.status.warn.fg),
                    error: rgba_to_color32(c.status.bad.fg),
                },
                state: StateColors {
                    hover: rgba_to_color32(c.state.hover),
                    pressed: rgba_to_color32(c.state.pressed),
                },
            },
            shape: ShapeTokens::for_scheme(scheme),
            size: SizeTokens::for_density(density),
            typography: TypeTokens::from_base(resolved.tokens.typography.body.size),
        }
    }

    /// Returns a copy of `self` with [`SizeTokens`] updated for `density`.
    #[must_use]
    pub const fn with_density(mut self, density: Density) -> Self {
        self.density = density;
        self.size = SizeTokens::for_density(density);
        self
    }
}

/// Custom color palette input for synthesizing [`Tokens`] from legacy color palettes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomColors {
    /// Primary panel and window background color.
    pub background: Color32,
    /// Secondary control and input field surface color.
    pub surface: Color32,
    /// Elevated surface color used for hovered controls and active affordances.
    pub surface_raised: Color32,
    /// Primary high-contrast foreground text color.
    pub text: Color32,
    /// Subdued foreground text color for labels and secondary metadata.
    pub text_muted: Color32,
    /// Primary accent color for focus rings, links, and active indicators.
    pub accent: Color32,
    /// Emphasized accent color for hovered or pressed accent states.
    pub accent_hover: Color32,
    /// Hairline border and outline color.
    pub border: Color32,
    /// Semantic error status color.
    pub error: Color32,
    /// Semantic warning status color.
    pub warning: Color32,
    /// Semantic success status color.
    pub success: Color32,
}

/// Computes the WCAG 2.1 contrast ratio between two colors in `[1.0, 21.0]` via [`craft_theme::contrast`].
#[must_use]
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    craft_theme::contrast::contrast_ratio(color32_to_rgba(a), color32_to_rgba(b)) as f32
}

fn readable_on(bg: Color32) -> Color32 {
    const DARK_INK: Color32 = Color32::from_rgb(0x18, 0x19, 0x1b);
    if contrast_ratio(Color32::WHITE, bg) >= contrast_ratio(DARK_INK, bg) {
        Color32::WHITE
    } else {
        DARK_INK
    }
}

fn builtin_for_brightness(scheme: Scheme, brightness: Brightness) -> &'static ThemeDef {
    let id = match (scheme, brightness) {
        (Scheme::Flat, Brightness::Dark) => "craft.artcraft",
        (Scheme::Flat, Brightness::MediumDark) => "craft.graphite",
        (Scheme::Flat, Brightness::MediumLight) => "craft.pro-light-gray",
        (Scheme::Flat, Brightness::Light) => "craft.artcraft",
        (Scheme::Quiet, Brightness::Dark) => "craft.studio",
        (Scheme::Quiet, Brightness::MediumDark) => "craft.vectorcraft-modern-medium",
        (Scheme::Quiet, Brightness::MediumLight) => "craft.soft",
        (Scheme::Quiet, Brightness::Light) => "craft.soft",
    };
    craft_theme::builtins()
        .iter()
        .find(|t| t.id.as_str() == id)
        .unwrap_or_else(|| &craft_theme::builtins()[0])
}

/// Resolves a [`craft_theme::Resolved`] token set for `(scheme, brightness, density)`.
#[must_use]
pub fn resolve_craft_theme(scheme: Scheme, brightness: Brightness, density: Density) -> Resolved {
    let theme = builtin_for_brightness(scheme, brightness);
    let appearance = Appearance {
        mode: brightness.to_craft_mode(),
        contrast: Contrast::Standard,
        size: density.to_craft_size(),
        text_size: TextSize::Small,
        reduced_motion: false,
    };
    craft_theme::resolve(theme, appearance, None)
}

/// Resolves a complete [`Tokens`] set for the given [`Scheme`] and [`Brightness`]
/// using [`Density::Comfortable`].
#[must_use]
pub fn resolve_tokens(scheme: Scheme, brightness: Brightness) -> Tokens {
    resolve_tokens_with_density(scheme, brightness, Density::Comfortable)
}

/// Resolves a complete [`Tokens`] set for the given [`Scheme`], [`Brightness`], and [`Density`]
/// using [`craft_theme::resolve`].
#[must_use]
pub fn resolve_tokens_with_density(
    scheme: Scheme,
    brightness: Brightness,
    density: Density,
) -> Tokens {
    let resolved = resolve_craft_theme(scheme, brightness, density);
    Tokens::from_resolved_with_brightness(&resolved, scheme, brightness, density)
}

/// Applies a [`craft_theme::Resolved`] token set directly to `ctx`, caching both the
/// [`craft_theme::Resolved`] value and the adapted [`Tokens`].
pub fn apply_resolved_to_ctx(
    ctx: &egui::Context,
    resolved: &Resolved,
    scheme: Scheme,
    density: Density,
    font_size: f32,
) {
    let tokens = Tokens::from_resolved(resolved, scheme, density);
    ctx.data_mut(|data| {
        data.insert_temp(resolved_storage_id(), resolved.clone());
    });
    apply_tokens_to_ctx(ctx, &tokens, font_size);
}

/// Applies [`Tokens`] and `font_size` to `ctx` across both `Theme::Dark` and `Theme::Light` slots.
pub fn apply_tokens_to_ctx(ctx: &egui::Context, tokens: &Tokens, font_size: f32) {
    let mut active = *tokens;
    active.typography = TypeTokens::from_base(font_size);

    let visuals = build_visuals(&active);
    let typo = active.typography;
    let sz = active.size;

    let mut scroll = ScrollStyle::thin();
    scroll.floating = true;
    scroll.bar_width = 6.0;
    scroll.handle_min_length = 20.0;
    scroll.bar_inner_margin = 2.0;
    scroll.bar_outer_margin = 2.0;

    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |style| {
            style.visuals = visuals.clone();
            style.spacing.item_spacing = egui::vec2(sz.gap_sm, sz.gap_sm);
            style.spacing.button_padding = egui::vec2(sz.pad_md, sz.gap_xs);
            style.spacing.interact_size = egui::vec2(40.0, sz.control_height);
            style.spacing.window_margin = Margin::same(margin_i8(sz.pad_md));
            style.spacing.menu_margin = Margin::same(margin_i8(sz.pad_sm));
            style.spacing.indent = 16.0;
            style.spacing.scroll = scroll;

            style
                .text_styles
                .insert(TextStyle::Small, FontId::proportional(typo.small));
            style
                .text_styles
                .insert(TextStyle::Body, FontId::proportional(typo.body));
            style
                .text_styles
                .insert(TextStyle::Button, FontId::proportional(typo.body));
            style
                .text_styles
                .insert(TextStyle::Heading, FontId::proportional(typo.heading));
            style
                .text_styles
                .insert(TextStyle::Monospace, FontId::monospace(typo.mono));
        });
    }

    ctx.set_theme(if active.dark_mode {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    });

    ctx.data_mut(|data| {
        data.insert_temp(tokens_storage_id(), active);
    });
}

/// Builds crisp, zero-shadow `egui::Visuals` from [`Tokens`].
#[must_use]
pub fn build_visuals(tokens: &Tokens) -> Visuals {
    let c = &tokens.colors;
    let s = &tokens.shape;
    let control_cr = corner_radius(s.control_radius);
    let floating_cr = corner_radius(s.floating_radius);

    let mut v = if tokens.dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = tokens.dark_mode;

    v.panel_fill = c.surface.panel;
    v.window_fill = c.surface.panel;
    v.faint_bg_color = c.surface.darker;
    v.extreme_bg_color = c.surface.field;
    v.weak_text_color = Some(c.text.muted);

    v.window_stroke = EguiStroke::new(s.stroke_width, c.line.border);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.window_corner_radius = floating_cr;
    v.menu_corner_radius = floating_cr;

    v.override_text_color = Some(c.text.primary);
    v.hyperlink_color = c.accent.accent;
    v.warn_fg_color = c.status.warning;
    v.error_fg_color = c.status.error;

    v.selection.bg_fill = c.accent.selected;
    v.selection.stroke = EguiStroke::new(s.stroke_width, c.accent.accent);

    v.widgets.noninteractive.bg_fill = c.surface.panel;
    v.widgets.noninteractive.weak_bg_fill = c.surface.panel;
    v.widgets.noninteractive.bg_stroke = EguiStroke::new(s.stroke_width, c.line.divider);
    v.widgets.noninteractive.fg_stroke = EguiStroke::new(s.stroke_width, c.text.primary);
    v.widgets.noninteractive.corner_radius = control_cr;
    v.widgets.noninteractive.expansion = 0.0;

    v.widgets.inactive.bg_fill = c.surface.button;
    v.widgets.inactive.weak_bg_fill = c.surface.button;
    v.widgets.inactive.bg_stroke = EguiStroke::new(s.stroke_width, c.line.button_edge);
    v.widgets.inactive.fg_stroke = EguiStroke::new(s.stroke_width, c.text.primary);
    v.widgets.inactive.corner_radius = control_cr;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = c.state.hover;
    v.widgets.hovered.weak_bg_fill = c.state.hover;
    v.widgets.hovered.bg_stroke = EguiStroke::new(s.stroke_width, c.accent.accent);
    v.widgets.hovered.fg_stroke = EguiStroke::new(s.stroke_width, c.text.primary);
    v.widgets.hovered.corner_radius = control_cr;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = c.state.pressed;
    v.widgets.active.weak_bg_fill = c.state.pressed;
    v.widgets.active.bg_stroke = EguiStroke::new(s.stroke_width, c.accent.strong);
    v.widgets.active.fg_stroke = EguiStroke::new(s.stroke_width, c.text.primary);
    v.widgets.active.corner_radius = control_cr;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = c.state.hover;
    v.widgets.open.weak_bg_fill = c.state.hover;
    v.widgets.open.bg_stroke = EguiStroke::new(s.stroke_width, c.accent.accent);
    v.widgets.open.fg_stroke = EguiStroke::new(s.stroke_width, c.text.primary);
    v.widgets.open.corner_radius = control_cr;
    v.widgets.open.expansion = 0.0;

    v
}

/// Retrieves the active [`Tokens`] stored in `ctx`, falling back to
/// `resolve_tokens(Scheme::Flat, Brightness::MediumDark)`.
#[must_use]
pub fn tokens_from_ctx(ctx: &egui::Context) -> Tokens {
    ctx.data(|data| data.get_temp::<Tokens>(tokens_storage_id()))
        .unwrap_or_else(|| resolve_tokens(Scheme::Flat, Brightness::MediumDark))
}

/// Retrieves the last [`craft_theme::Resolved`] stored in `ctx` by [`apply_resolved_to_ctx`].
#[must_use]
pub fn resolved_from_ctx(ctx: &egui::Context) -> Option<Resolved> {
    ctx.data(|data| data.get_temp::<Resolved>(resolved_storage_id()))
}

/// Synthesizes [`Tokens`] from custom theme colors while preserving Craft [`Scheme`] geometry.
#[must_use]
pub fn tokens_from_custom_colors(scheme: Scheme, dark_mode: bool, custom: CustomColors) -> Tokens {
    let brightness = if dark_mode {
        Brightness::MediumDark
    } else {
        Brightness::Light
    };

    let darker = if dark_mode {
        lerp_color(custom.background, Color32::BLACK, 0.18)
    } else {
        lerp_color(custom.background, custom.border, 0.25)
    };
    let chrome = match scheme {
        Scheme::Flat => darker,
        Scheme::Quiet => custom.background,
    };
    let canvas = lerp_color(custom.background, custom.surface, 0.5);
    let disabled = lerp_color(custom.text_muted, custom.background, 0.35);
    let selected = lerp_color(custom.background, custom.accent, 0.24);
    let pressed = lerp_color(custom.surface_raised, custom.accent, 0.18);
    let button_edge = lerp_color(custom.border, custom.text_muted, 0.2);
    let divider = lerp_color(custom.border, custom.background, 0.25);

    Tokens {
        scheme,
        brightness,
        density: Density::Comfortable,
        dark_mode,
        colors: ColorTokens {
            surface: SurfaceColors {
                chrome,
                panel: custom.background,
                darker,
                canvas,
                field: custom.surface,
                button: custom.surface,
                shade: darker,
            },
            line: LineColors {
                border: custom.border,
                field_edge: custom.border,
                button_edge,
                divider,
                grip: button_edge,
            },
            text: TextColors {
                primary: custom.text,
                muted: custom.text_muted,
                disabled,
                on_accent: readable_on(custom.accent),
            },
            accent: AccentColors {
                accent: custom.accent,
                strong: custom.accent_hover,
                selected,
            },
            status: StatusColors {
                info: custom.accent,
                success: custom.success,
                warning: custom.warning,
                error: custom.error,
            },
            state: StateColors {
                hover: custom.surface_raised,
                pressed,
            },
        },
        shape: ShapeTokens::for_scheme(scheme),
        size: SizeTokens::default(),
        typography: TypeTokens::default(),
    }
}

const fn corner_radius(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.clamp(0.0, 255.0).round() as u8)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, _] = a.to_srgba_unmultiplied();
    let [br, bg, bb, _] = b.to_srgba_unmultiplied();
    let mix = |x: u8, y: u8| -> u8 {
        f32::from(x)
            .mul_add(1.0 - t, f32::from(y) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

const fn margin_i8(value: f32) -> i8 {
    value.clamp(i8::MIN as f32, i8::MAX as f32).round() as i8
}

fn tokens_storage_id() -> Id {
    Id::unique("luracs_egui::theme_egui::active_tokens")
}

fn resolved_storage_id() -> Id {
    Id::unique("luracs_egui::theme_egui::active_resolved")
}

/// Canonical Craft appearance configuration derived from `luracs_core::settings::Theme`.
///
/// # Examples
///
/// ```
/// use eframe::egui;
/// use luracs_core::theme::catppuccin_mocha;
/// use luracs_egui::theme_egui::{CraftAppearance, Density, Scheme, apply_appearance, tokens_from_ctx};
///
/// let ctx = egui::Context::default();
/// let appearance = CraftAppearance {
///     scheme: Scheme::Quiet,
///     brightness: None,
///     density: Density::Compact,
/// };
/// apply_appearance(&ctx, &catppuccin_mocha(), appearance, 14.0);
/// assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CraftAppearance {
    /// Surface geometry and elevation scheme (`Flat` or `Quiet`).
    pub scheme: Scheme,
    /// Optional explicit Craft brightness tone overriding the active theme's palette.
    pub brightness: Option<Brightness>,
    /// Spacing and chrome density preset (`Compact` or `Comfortable`).
    pub density: Density,
}

/// Converts an `egui::Color32` back into a `luracs_domain::Color`.
pub trait FromEguiColor {
    /// Converts this `egui` color into an unmultiplied sRGBA domain [`Color`].
    fn to_domain(self) -> Color;
}

/// Extension trait for applying a [`ResolvedPlotColors`] palette to a 1D plot.
pub trait ResolvedPlotColorsExt {
    /// Applies foreground, grid, and background colors to `plot`.
    fn apply_to(&self, plot: &mut rsplot::Plot1D);
}

/// Converts a `luracs_domain::Color` into an `egui::Color32`.
pub trait ToEguiColor {
    /// Converts this domain color into an `egui::Color32`.
    fn to_egui(self) -> egui::Color32;
}

/// Converts a `luracs_domain::Stroke` into an `egui::Stroke`.
pub trait ToEguiStroke {
    /// Converts this domain stroke (width in logical px and color) into an `egui::Stroke`.
    fn to_egui(self) -> egui::Stroke;
}

const ROOT_ENV_DATA_KEY: &str = "luracs_craft_root_env";

/// Builds a [`craft_ui_contract::runtime::env::RootEnv`] matching `theme_def`, `dark_mode`, and
/// `density`, and caches it on `ctx` for `craft_ui_shell::shell::embed::before_input`.
fn store_craft_root_env(
    ctx: &egui::Context,
    theme_def: ThemeDef,
    dark_mode: bool,
    density: Density,
) {
    let mode = if dark_mode {
        craft_theme::ModeChoice::Dark
    } else {
        craft_theme::ModeChoice::Light
    };
    let root = craft_ui_contract::runtime::env::RootEnv::new()
        .library_theme(std::sync::Arc::new(theme_def))
        .mode(mode)
        .density(density.to_craft_size());
    ctx.data_mut(|d| {
        d.insert_temp(Id::unique(ROOT_ENV_DATA_KEY), root);
    });
}

/// Returns the active [`craft_ui_contract::runtime::env::RootEnv`] cached on `ctx` by
/// [`apply_appearance`], falling back to a dark Craft theme when none has been applied yet.
#[must_use]
pub fn craft_root_env(ctx: &egui::Context) -> craft_ui_contract::runtime::env::RootEnv {
    ctx.data(|d| {
        d.get_temp::<craft_ui_contract::runtime::env::RootEnv>(Id::unique(ROOT_ENV_DATA_KEY))
    })
    .unwrap_or_else(|| {
        craft_ui_contract::runtime::env::RootEnv::new()
            .library_theme(std::sync::Arc::new(
                builtin_for_brightness(Scheme::Flat, Brightness::Dark).clone(),
            ))
            .mode(craft_theme::ModeChoice::Dark)
            .density(Density::Comfortable.to_craft_size())
    })
}

/// Applies `appearance` and `font_size` (in logical points) to `ctx`.
///
/// Uses `theme_def` when `appearance.brightness` is `None`, or the resolved
/// Craft palette when a brightness override is set. When `theme_def` matches a
/// built-in Craft theme (e.g. `"craft.graphite"`), resolves directly via
/// [`craft_theme::resolve`] and caches [`craft_theme::Resolved`] on `ctx`.
pub fn apply_appearance(
    ctx: &egui::Context,
    theme_def: &ThemeDefinition,
    appearance: CraftAppearance,
    font_size: f32,
) {
    if let Some(tone) = appearance.brightness {
        let craft_def = builtin_for_brightness(appearance.scheme, tone).clone();
        let resolved = resolve_craft_theme(appearance.scheme, tone, appearance.density);
        let tokens = resolve_tokens_with_density(appearance.scheme, tone, appearance.density);
        store_craft_root_env(ctx, craft_def, tone.is_dark(), appearance.density);
        apply_resolved_to_ctx(
            ctx,
            &resolved,
            appearance.scheme,
            appearance.density,
            font_size,
        );
        // Preserve the explicit `Brightness` tone tag on the cached `Tokens`.
        apply_tokens_to_ctx(ctx, &tokens, font_size);
        return;
    }

    let dark_mode = matches!(theme_def.meta.variant, Variant::Dark);
    let craft_appearance = appearance.to_craft_appearance(dark_mode);
    if let Some(craft_def) = craft_theme::builtins()
        .iter()
        .find(|t| t.id.as_str() == theme_def.meta.name)
    {
        let resolved = craft_theme::resolve(craft_def, craft_appearance, None);
        store_craft_root_env(ctx, craft_def.clone(), dark_mode, appearance.density);
        apply_resolved_to_ctx(
            ctx,
            &resolved,
            appearance.scheme,
            appearance.density,
            font_size,
        );
        return;
    }

    // Legacy / Catppuccin theme: cache a synthesized `craft_theme::Resolved` while preserving
    // exact legacy `ThemeColors` mapping in `Tokens`.
    let craft_def = theme_def.to_craft_theme();
    let resolved = craft_theme::resolve(&craft_def, craft_appearance, None);
    store_craft_root_env(ctx, craft_def, dark_mode, appearance.density);
    apply_resolved_to_ctx(
        ctx,
        &resolved,
        appearance.scheme,
        appearance.density,
        font_size,
    );
    let tokens =
        tokens_from_theme_with_scheme(theme_def, appearance.scheme).with_density(appearance.density);
    apply_tokens_to_ctx(ctx, &tokens, font_size);
}

/// Applies a [`craft_theme::Resolved`] token set directly to `ctx` with the given
/// [`CraftAppearance`] geometry/density and `font_size`.
pub fn apply_resolved(
    ctx: &egui::Context,
    resolved: &Resolved,
    appearance: CraftAppearance,
    font_size: f32,
) {
    apply_resolved_to_ctx(
        ctx,
        resolved,
        appearance.scheme,
        appearance.density,
        font_size,
    );
}

/// Builds zero-shadow [`egui::Visuals`] directly from a [`craft_theme::Resolved`] token set.
#[must_use]
pub fn visuals_from_resolved(
    resolved: &Resolved,
    scheme: Scheme,
    density: Density,
) -> egui::Visuals {
    build_visuals(&Tokens::from_resolved(resolved, scheme, density))
}

/// Applies a [`ResolvedPlotColors`] palette to a retained `rsplot::Plot1D` widget.
pub fn apply_plot_colors(colors: &ResolvedPlotColors, plot: &mut rsplot::Plot1D) {
    // NOTE: Opaque theme grid colors are softened to ~11% alpha of the axis color
    // so grid lines remain visually subordinate to spectrum traces.
    let grid = if colors.grid.a == 255 {
        egui::Color32::from_rgba_unmultiplied(colors.axis.r, colors.axis.g, colors.axis.b, 28)
    } else {
        colors.grid.to_egui()
    };
    plot.set_foreground_colors(colors.axis.to_egui(), grid);
    plot.set_background_colors(colors.background.to_egui(), colors.background.to_egui());
}

/// Applies persisted Craft appearance and font size from `theme_settings` to `ctx` on startup.
pub fn apply_startup_theme(
    ctx: &egui::Context,
    theme_def: &ThemeDefinition,
    theme_settings: &luracs_core::settings::Theme,
) {
    apply_appearance(
        ctx,
        theme_def,
        CraftAppearance::from_theme_settings(theme_settings),
        theme_settings.font_size as f32,
    );
}

/// Formats an optional Craft [`Brightness`] override for persistence in `config.toml`.
#[must_use]
pub const fn format_craft_brightness(brightness: Option<Brightness>) -> Option<&'static str> {
    match brightness {
        Some(Brightness::Dark) => Some("dark"),
        Some(Brightness::MediumDark) => Some("medium_dark"),
        Some(Brightness::MediumLight) => Some("medium_light"),
        Some(Brightness::Light) => Some("light"),
        None => None,
    }
}

/// Formats a Craft UI [`Density`] for persistence in `config.toml`.
#[must_use]
pub const fn format_craft_density(density: Density) -> &'static str {
    density.slug()
}

/// Formats a Craft surface [`Scheme`] for persistence in `config.toml`.
#[must_use]
pub const fn format_craft_scheme(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Flat => "flat",
        Scheme::Quiet => "quiet",
    }
}

/// Parses a persisted Craft brightness tone string (`"dark"`, `"medium_dark"`, `"medium_light"`, or `"light"`).
#[must_use]
pub fn parse_craft_brightness(raw: Option<&str>) -> Option<Brightness> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("dark") => Some(Brightness::Dark),
        Some("medium_dark") => Some(Brightness::MediumDark),
        Some("medium_light") => Some(Brightness::MediumLight),
        Some("light") => Some(Brightness::Light),
        _ => None,
    }
}

/// Parses a persisted Craft UI density string (`"compact"` or `"comfortable"`).
///
/// Defaults to [`Density::Comfortable`] when absent or unrecognised.
#[must_use]
pub fn parse_craft_density(raw: Option<&str>) -> Density {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("compact") => Density::Compact,
        _ => Density::Comfortable,
    }
}

/// Parses a persisted Craft surface scheme string (`"flat"` or `"quiet"`).
///
/// Defaults to [`Scheme::Flat`] when absent or unrecognised.
#[must_use]
pub fn parse_craft_scheme(raw: Option<&str>) -> Scheme {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("quiet") => Scheme::Quiet,
        _ => Scheme::Flat,
    }
}

/// Synthesizes Craft [`Tokens`] from a `LuRaCs` [`ThemeDefinition`] using an explicit [`Scheme`].
#[must_use]
pub fn tokens_from_theme_with_scheme(theme: &ThemeDefinition, scheme: Scheme) -> Tokens {
    let c = &theme.colors;
    let dark_mode = matches!(theme.meta.variant, Variant::Dark);
    tokens_from_custom_colors(
        scheme,
        dark_mode,
        CustomColors {
            background: c.background.to_egui(),
            surface: c.surface.to_egui(),
            surface_raised: c.surface_raised.to_egui(),
            text: c.text.to_egui(),
            text_muted: c.text_muted.to_egui(),
            accent: c.accent.to_egui(),
            accent_hover: c.accent_hover.to_egui(),
            border: c.border.to_egui(),
            error: c.error.to_egui(),
            warning: c.warning.to_egui(),
            success: c.success.to_egui(),
        },
    )
}

impl ToEguiColor for Color {
    fn to_egui(self) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r, self.g, self.b, self.a)
    }
}

impl ToEguiColor for Rgba {
    fn to_egui(self) -> egui::Color32 {
        rgba_to_color32(self)
    }
}

impl CraftAppearance {
    /// Converts this [`CraftAppearance`] into a [`craft_theme::Appearance`] using `dark_mode`
    /// when no explicit [`Self::brightness`] override is set.
    #[must_use]
    pub const fn to_craft_appearance(self, dark_mode: bool) -> Appearance {
        let mode = match self.brightness {
            Some(tone) => tone.to_craft_mode(),
            None if dark_mode => Mode::Dark,
            None => Mode::Light,
        };
        Appearance {
            mode,
            contrast: Contrast::Standard,
            size: self.density.to_craft_size(),
            text_size: TextSize::Small,
            reduced_motion: false,
        }
    }

    /// Parses a [`CraftAppearance`] from persisted [`luracs_core::settings::Theme`] fields.
    #[must_use]
    pub fn from_theme_settings(theme: &luracs_core::settings::Theme) -> Self {
        Self {
            scheme: parse_craft_scheme(theme.craft_scheme.as_deref()),
            brightness: parse_craft_brightness(theme.craft_brightness.as_deref()),
            density: parse_craft_density(theme.craft_density.as_deref()),
        }
    }

    /// Persists this [`CraftAppearance`] back into [`luracs_core::settings::Theme`].
    pub fn write_to_theme_settings(&self, theme: &mut luracs_core::settings::Theme) {
        theme.craft_scheme = Some(format_craft_scheme(self.scheme).to_owned());
        theme.craft_brightness = format_craft_brightness(self.brightness).map(str::to_owned);
        theme.craft_density = Some(format_craft_density(self.density).to_owned());
    }
}

impl ResolvedPlotColorsExt for ResolvedPlotColors {
    fn apply_to(&self, plot: &mut rsplot::Plot1D) {
        apply_plot_colors(self, plot);
    }
}

impl ToEguiStroke for Stroke {
    fn to_egui(self) -> egui::Stroke {
        egui::Stroke::new(self.width, self.color.to_egui())
    }
}

impl FromEguiColor for egui::Color32 {
    fn to_domain(self) -> Color {
        let [r, g, b, a] = self.to_srgba_unmultiplied();
        Color::from_rgba_unmultiplied(r, g, b, a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_core::theme::{catppuccin_latte, catppuccin_mocha};

    #[test]
    fn all_schemes_and_brightnesses_resolve_with_wcag_aa_contrast() {
        for scheme in Scheme::ALL {
            for brightness in Brightness::ALL {
                let tokens = resolve_tokens(scheme, brightness);
                assert_eq!(tokens.scheme, scheme);
                assert_eq!(tokens.brightness, brightness);
                assert_eq!(tokens.dark_mode, brightness.is_dark());
                assert!(
                    contrast_ratio(tokens.colors.text.primary, tokens.colors.surface.panel) >= 4.5,
                    "expected text/panel contrast >= 4.5 for {scheme:?}/{brightness:?}"
                );
            }
        }
    }

    #[test]
    fn apply_appearance_populates_craft_tokens_zero_shadow_and_thin_scrollbars() {
        let dark = catppuccin_mocha();
        let ctx = egui::Context::default();
        apply_appearance(&ctx, &dark, CraftAppearance::default(), 14.0);

        let tokens = tokens_from_ctx(&ctx);
        assert!(tokens.dark_mode);
        assert_eq!(tokens.scheme, Scheme::Flat);
        assert_eq!(tokens.density, Density::Comfortable);
        assert_eq!(
            tokens.colors.surface.panel,
            dark.colors.background.to_egui()
        );
        assert_eq!(tokens.colors.accent.accent, dark.colors.accent.to_egui());
        assert_eq!(tokens.typography.body, 14.0);

        let style = ctx.style_of(egui::Theme::Dark);
        assert_eq!(style.visuals.window_shadow, egui::epaint::Shadow::NONE);
        assert_eq!(style.visuals.popup_shadow, egui::epaint::Shadow::NONE);
        assert_eq!(style.spacing.scroll.bar_width, 6.0);
    }

    #[test]
    fn apply_appearance_updates_scheme_brightness_density_theme_and_font_size() {
        let dark = catppuccin_mocha();
        let light = catppuccin_latte();
        let ctx = egui::Context::default();

        apply_appearance(&ctx, &dark, CraftAppearance::default(), 14.0);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Flat);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 4.0);
        assert_eq!(tokens_from_ctx(&ctx).shape.floating_radius, 8.0);
        assert_eq!(tokens_from_ctx(&ctx).size.rail_width, 40.0);

        // Switch scheme to Quiet + density to Compact + font size to 16.0.
        let quiet_compact = CraftAppearance {
            scheme: Scheme::Quiet,
            brightness: None,
            density: Density::Compact,
        };
        apply_appearance(&ctx, &dark, quiet_compact, 16.0);
        let tokens = tokens_from_ctx(&ctx);
        assert_eq!(tokens.scheme, Scheme::Quiet);
        assert_eq!(tokens.shape.control_radius, 8.0);
        assert_eq!(tokens.shape.floating_radius, 14.0);
        assert_eq!(tokens.density, Density::Compact);
        assert_eq!(tokens.size.rail_width, 36.0);
        assert_eq!(tokens.typography.body, 16.0);
        assert!(tokens.dark_mode);

        // Switching theme preserves the selected CraftAppearance.
        apply_appearance(&ctx, &light, quiet_compact, 16.0);
        let tokens = tokens_from_ctx(&ctx);
        assert!(!tokens.dark_mode);
        assert_eq!(tokens.scheme, Scheme::Quiet);
        assert_eq!(tokens.density, Density::Compact);
        assert_eq!(
            tokens.colors.surface.panel,
            light.colors.background.to_egui()
        );

        // Brightness override applies resolved Craft palette regardless of ThemeDefinition.
        let override_light = CraftAppearance {
            scheme: Scheme::Quiet,
            brightness: Some(Brightness::Light),
            density: Density::Comfortable,
        };
        apply_appearance(&ctx, &dark, override_light, 14.0);
        let tokens = tokens_from_ctx(&ctx);
        assert_eq!(tokens.scheme, Scheme::Quiet);
        assert_eq!(tokens.brightness, Brightness::Light);
        assert_eq!(tokens.density, Density::Comfortable);
        assert!(!tokens.dark_mode);
    }

    #[test]
    fn build_visuals_reflects_dark_and_light_theme_variants() {
        let dark = catppuccin_mocha();
        let dark_v = build_visuals(&tokens_from_theme_with_scheme(&dark, Scheme::Flat));
        assert!(dark_v.dark_mode);
        assert_eq!(dark_v.panel_fill, dark.colors.background.to_egui());
        assert_eq!(dark_v.override_text_color, Some(dark.colors.text.to_egui()));
        assert_eq!(dark_v.error_fg_color, dark.colors.error.to_egui());

        let light = catppuccin_latte();
        let light_v = build_visuals(&tokens_from_theme_with_scheme(&light, Scheme::Flat));
        assert!(!light_v.dark_mode);
        assert_eq!(light_v.panel_fill, light.colors.background.to_egui());
    }

    #[test]
    fn color_and_stroke_roundtrip_between_domain_and_egui() {
        let opaque = Color::from_rgb(12, 34, 56);
        assert_eq!(opaque.to_egui().to_domain(), opaque);

        let translucent = Color::from_rgba_unmultiplied(120, 180, 240, 128);
        let rt = translucent.to_egui().to_domain();
        assert_eq!(rt.a, 128);
        assert!(rt.r.abs_diff(translucent.r) <= 1);
        assert!(rt.g.abs_diff(translucent.g) <= 1);
        assert!(rt.b.abs_diff(translucent.b) <= 1);

        let stroke = Stroke::new(1.5, Color::RED).to_egui();
        assert_eq!(stroke.width, 1.5);
        assert_eq!(stroke.color, Color::RED.to_egui());
    }

    #[test]
    fn craft_appearance_settings_roundtrip_and_startup_restore() {
        for scheme in Scheme::ALL {
            assert_eq!(
                parse_craft_scheme(Some(format_craft_scheme(scheme))),
                scheme
            );
        }
        assert_eq!(parse_craft_scheme(None), Scheme::Flat);
        assert_eq!(parse_craft_scheme(Some("unknown")), Scheme::Flat);

        for brightness in Brightness::ALL {
            let formatted = format_craft_brightness(Some(brightness)).unwrap();
            assert_eq!(parse_craft_brightness(Some(formatted)), Some(brightness));
        }
        assert_eq!(format_craft_brightness(None), None);
        assert_eq!(parse_craft_brightness(None), None);
        assert_eq!(parse_craft_brightness(Some("unknown")), None);

        for density in Density::ALL {
            assert_eq!(
                parse_craft_density(Some(format_craft_density(density))),
                density
            );
        }
        assert_eq!(parse_craft_density(None), Density::Comfortable);
        assert_eq!(parse_craft_density(Some("unknown")), Density::Comfortable);

        let appearance = CraftAppearance {
            scheme: Scheme::Quiet,
            brightness: Some(Brightness::MediumDark),
            density: Density::Compact,
        };
        let mut theme_cfg = luracs_core::settings::Theme {
            font_size: 13,
            ..Default::default()
        };
        appearance.write_to_theme_settings(&mut theme_cfg);
        assert_eq!(theme_cfg.craft_scheme.as_deref(), Some("quiet"));
        assert_eq!(theme_cfg.craft_brightness.as_deref(), Some("medium_dark"));
        assert_eq!(theme_cfg.craft_density.as_deref(), Some("compact"));
        assert_eq!(CraftAppearance::from_theme_settings(&theme_cfg), appearance);

        let dark_def = catppuccin_mocha();
        let ctx_dark = egui::Context::default();
        apply_startup_theme(&ctx_dark, &dark_def, &theme_cfg);
        let tokens_dark = tokens_from_ctx(&ctx_dark);
        assert_eq!(tokens_dark.scheme, Scheme::Quiet);
        assert_eq!(tokens_dark.brightness, Brightness::MediumDark);
        assert_eq!(tokens_dark.density, Density::Compact);
        assert_eq!(tokens_dark.size.rail_width, 36.0);
        assert_eq!(tokens_dark.typography.body, 13.0);
        assert!(tokens_dark.dark_mode);

        let ctx_light = egui::Context::default();
        let theme_cfg_light = luracs_core::settings::Theme {
            craft_scheme: Some("quiet".into()),
            craft_brightness: Some("medium_light".into()),
            craft_density: Some("comfortable".into()),
            font_size: 14,
            ..Default::default()
        };
        apply_startup_theme(&ctx_light, &dark_def, &theme_cfg_light);
        let tokens_light = tokens_from_ctx(&ctx_light);
        assert_eq!(tokens_light.scheme, Scheme::Quiet);
        assert_eq!(tokens_light.brightness, Brightness::MediumLight);
        assert_eq!(tokens_light.density, Density::Comfortable);
        assert_eq!(tokens_light.size.rail_width, 40.0);
        assert_eq!(tokens_light.typography.body, 14.0);
        assert!(!tokens_light.dark_mode);
    }

    #[test]
    fn apply_resolved_and_visuals_from_resolved_use_craft_theme_directly() {
        let graphite = craft_theme::builtins()
            .iter()
            .find(|t| t.id.as_str() == "craft.graphite")
            .expect("craft.graphite builtin");
        let appearance = CraftAppearance {
            scheme: Scheme::Flat,
            brightness: None,
            density: Density::Compact,
        };
        let resolved = craft_theme::resolve(graphite, appearance.to_craft_appearance(true), None);
        let visuals = visuals_from_resolved(&resolved, appearance.scheme, appearance.density);
        assert!(visuals.dark_mode);
        assert_eq!(
            visuals.panel_fill,
            resolved.tokens.color.surface.panel.to_egui()
        );

        let ctx = egui::Context::default();
        apply_resolved(&ctx, &resolved, appearance, 15.0);
        assert_eq!(resolved_from_ctx(&ctx), Some(resolved));
        assert_eq!(tokens_from_ctx(&ctx).typography.body, 15.0);

        let client = craft_theme_store::SuiteClient::memory();
        assert!(client.shown().is_empty());
    }
}
