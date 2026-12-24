//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}`, `luracs_core::theme`,
//! [`craft_theme::Resolved`], and [`craft_ui_contract::runtime::env::RootEnv`].
//!
//! Unifies `craft-ui-*` and `egui` onto a single [`craft_theme::ThemeDef`] source of truth:
//! - [`craft_root_env`] feeds [`RootEnv`] with [`EguiStyle::Theme`] and [`NumberKeys::Bar`]
//!   into `craft-ui-contract` on every frame.
//! - [`apply_appearance`] / [`apply_startup_theme`] resolve [`craft_theme::Resolved`] once,
//!   cache both [`RootEnv`] and the thin [`Tokens`] view on [`egui::Context`], and apply
//!   zero-shadow Craft visuals, spacing, typography, and thin scrollbars to `egui`.

use std::sync::Arc;

use std::sync::OnceLock;

use craft_theme::{
    AppSizes, Appearance, Contrast, InterfaceFont, Mode, ModeChoice, Resolved, Rgba, Size,
    SizeValue, TextSize, ThemeDef,
};
use craft_ui_contract::contract::StripeStart;
use craft_ui_contract::runtime::egui::style::EguiStyle;
use craft_ui_contract::runtime::env::RootEnv;
use craft_ui_contract::style::ScrollBarSize;
use craft_ui_panels::docking::IconGroupSeparator;
use craft_ui_widgets::buttons::{ActiveLook, OutlineButtonFill, PrimaryButtonLook, TextToggleLook};
use craft_ui_widgets::choice::{RadioDotSize, SegmentedLook, SwatchWidth};
use craft_ui_widgets::display::ProgressLook;
use craft_ui_widgets::list::ToggleCheckSize;
use craft_ui_widgets::menu::MenuMarkLook;
use craft_ui_widgets::tabs::{DocumentTabLook, TabTitleWidth};
use craft_ui_widgets::text::NumberKeys;
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Id, Margin, Stroke as EguiStroke, TextStyle, Theme,
    ThemePreference, Visuals, epaint::Shadow, style::ScrollStyle, style::WidgetVisuals,
};
use luracs_core::theme::{ResolvedPlotColors, default_mode_for};
use luracs_domain::{Color, Stroke};
use serde::{Deserialize, Serialize};

const ROOT_ENV_DATA_KEY: &str = "luracs_craft_root_env";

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
    fn to_egui(self) -> Color32;
}

/// Converts a `luracs_domain::Stroke` into an `egui::Stroke`.
pub trait ToEguiStroke {
    /// Converts this domain stroke (width in logical px and color) into an `egui::Stroke`.
    fn to_egui(self) -> EguiStroke;
}

/// Accent and selection colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColors {
    /// Primary brand/focus accent color used for active indicators and links.
    pub accent: Color32,
    /// Tinted fill color for selected rows, tabs, and text selections.
    pub selected: Color32,
    /// Emphasized accent shade used for pressed borders and high-contrast highlights.
    pub strong: Color32,
}

/// The four Craft brightness tones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Brightness {
    /// The darkest tone.
    Dark,
    /// The lightest tone.
    Light,
    /// The medium dark tone (default).
    #[default]
    MediumDark,
    /// The medium light tone.
    MediumLight,
}

/// Semantic color tokens grouped by visual role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTokens {
    /// Brand accent, strong emphasis, and selection colors.
    pub accent: AccentColors,
    /// Stroke and hairline colors for borders, edges, dividers, and grips.
    pub line: LineColors,
    /// Interactive hover and pressed state fill colors.
    pub state: StateColors,
    /// Semantic status indicator colors (info, success, warning, error).
    pub status: StatusColors,
    /// Background surface fills across chrome, panels, canvases, and controls.
    pub surface: SurfaceColors,
    /// Foreground text colors across primary, muted, disabled, and on-accent roles.
    pub text: TextColors,
}

/// Canonical Craft appearance configuration derived from `luracs_core::settings::Theme`.
///
/// # Examples
///
/// ```
/// use eframe::egui;
/// use luracs_core::theme::catppuccin_mocha;
/// use luracs_egui_kit::theme_egui::{CraftAppearance, Density, Scheme, apply_appearance, tokens_from_ctx};
///
/// let ctx = egui::Context::default();
/// let appearance = CraftAppearance {
///     scheme: Scheme::Quiet,
///     brightness: None,
///     density: Density::Compact,
///     ..Default::default()
/// };
/// apply_appearance(&ctx, &catppuccin_mocha(), appearance, 14.0);
/// assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CraftAppearance {
    /// Optional explicit Craft brightness tone overriding the active theme's palette.
    pub brightness: Option<Brightness>,
    /// Spacing and chrome density preset (`Compact` or `Comfortable`).
    pub density: Density,
    /// Surface geometry and elevation scheme (`Flat` or `Quiet`).
    pub scheme: Scheme,
    /// Interface font face selection (`Inter` bundled stack or `System` OS UI face).
    pub ui_font: UiFont,
}

/// UI spacing and chrome density preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    /// Standard Craft spacing and chrome heights.
    #[default]
    Comfortable,
    /// Tighter chrome heights, padding, and control spacing for high information density.
    Compact,
}

/// Stroke and hairline colors for borders, edges, dividers, and grips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColors {
    /// Outer panel, window, and card border color.
    pub border: Color32,
    /// Outline color for inactive buttons and segmented controls.
    pub button_edge: Color32,
    /// Subtle hairline color for internal section and toolbar dividers.
    pub divider: Color32,
    /// Hairline outline color for text and numeric input fields.
    pub field_edge: Color32,
    /// Drag-handle and splitter grip indicator color.
    pub grip: Color32,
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
    /// Primary toolbar height (`pt`).
    pub bar_height: f32,
    /// Standard single-row control height (`pt`) for buttons and input fields.
    pub control_height: f32,
    /// Large spacing gap (`pt`) between distinct sections.
    pub gap_lg: f32,
    /// Medium spacing gap (`pt`) between sibling groups.
    pub gap_md: f32,
    /// Small spacing gap (`pt`) used as default `egui` item spacing.
    pub gap_sm: f32,
    /// Extra-small spacing gap (`pt`) between tightly coupled elements.
    pub gap_xs: f32,
    /// Top menu bar height (`pt`).
    pub menu_bar_height: f32,
    /// Medium container padding (`pt`) used for panels, windows, and button horizontal padding.
    pub pad_md: f32,
    /// Small container padding (`pt`) used for menus and compact frames.
    pub pad_sm: f32,
    /// Vertical activity rail width (`pt`).
    pub rail_width: f32,
    /// Dock split resize gutter thickness (`pt`).
    pub splitter_width: f32,
    /// Bottom status bar height (`pt`).
    pub status_height: f32,
    /// Dock and strip tab bar height (`pt`).
    pub tab_height: f32,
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
    /// Error / failure status color.
    pub error: Color32,
    /// Informational status tint.
    pub info: Color32,
    /// Positive / healthy status color.
    pub success: Color32,
    /// Caution / degraded status color.
    pub warning: Color32,
}

/// Surface background colors across chrome, panels, canvases, and controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceColors {
    /// Inactive button surface fill.
    pub button: Color32,
    /// Workspace canvas backdrop behind plots or documents.
    pub canvas: Color32,
    /// Outer workbench chrome fill (rails, tab strips, and toolbars).
    pub chrome: Color32,
    /// Recessed background fill for subtle alternating rows and headers.
    pub darker: Color32,
    /// Background fill for editable text and numeric fields.
    pub field: Color32,
    /// Primary docked panel and window background fill.
    pub panel: Color32,
    /// Translucent modal backdrop scrim covering background UI.
    pub scrim: Color32,
    /// Deepest shade fill used for inset tracks and subtle depth separation.
    pub shade: Color32,
}

/// Foreground text colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextColors {
    /// Low-emphasis text color for disabled controls.
    pub disabled: Color32,
    /// Secondary subdued text color for captions, units, and hints.
    pub muted: Color32,
    /// High-contrast foreground color guaranteed legible over [`AccentColors::accent`].
    pub on_accent: Color32,
    /// Primary high-contrast body and label text color.
    pub primary: Color32,
}

/// Thin [`craft_theme::Resolved`]-backed design token view cached on [`egui::Context`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    /// Brightness tone selected from the scheme's four-step scale.
    pub brightness: Brightness,
    /// Semantic color tokens projected directly from [`craft_theme::Resolved`].
    pub colors: ColorTokens,
    /// Whether the active palette represents a dark UI mode.
    pub dark_mode: bool,
    /// Active UI spacing and chrome density preset.
    pub density: Density,
    /// Visual scheme controlling surface layering and corner radius scale.
    pub scheme: Scheme,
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
    /// Section and dialog heading font size (`pt`).
    pub heading: f32,
    /// Monospace font size (`pt`) for numeric readouts and code.
    pub mono: f32,
    /// Secondary caption and metadata font size (`pt`).
    pub small: f32,
}

/// UI font face choice: bundled `Inter` (`Inter-Regular` / `Inter-SemiBold`) or host OS UI font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFont {
    /// Bundled Craft `Inter` (`Inter-Regular` + `Inter-SemiBold`) for deterministic cross-machine typography.
    #[default]
    Inter,
    /// Host operating system desktop UI font (`system-ui`, falling back to bundled `Inter` if unavailable).
    System,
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

impl CraftAppearance {
    /// Parses a [`CraftAppearance`] from persisted [`luracs_core::settings::Theme`] fields.
    ///
    /// Always resolves [`Scheme::Flat`] (the single built-in surface style).
    #[must_use]
    pub fn from_theme_settings(theme: &luracs_core::settings::Theme) -> Self {
        Self {
            brightness: parse_craft_brightness(theme.craft_brightness.as_deref()),
            density: parse_craft_density(theme.craft_density.as_deref()),
            scheme: Scheme::Flat,
            ui_font: parse_craft_ui_font(theme.craft_ui_font.as_deref()),
        }
    }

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

    /// Persists this [`CraftAppearance`] back into [`luracs_core::settings::Theme`].
    pub fn write_to_theme_settings(&self, theme: &mut luracs_core::settings::Theme) {
        theme.craft_scheme = Some(format_craft_scheme(self.scheme).to_owned());
        theme.craft_brightness = format_craft_brightness(self.brightness).map(str::to_owned);
        theme.craft_density = Some(format_craft_density(self.density).to_owned());
        theme.craft_ui_font = Some(format_craft_ui_font(self.ui_font).to_owned());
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

    /// Maps this density preset to its [`craft_theme::Size`].
    #[must_use]
    pub const fn to_craft_size(self) -> Size {
        match self {
            Self::Compact => Size::Compact,
            Self::Comfortable => Size::Comfortable,
        }
    }
}

impl FromEguiColor for Color32 {
    fn to_domain(self) -> Color {
        let [red, green, blue, alpha] = self.to_srgba_unmultiplied();
        Color::from_rgba_unmultiplied(red, green, blue, alpha)
    }
}

impl ResolvedPlotColorsExt for ResolvedPlotColors {
    fn apply_to(&self, plot: &mut rsplot::Plot1D) {
        apply_plot_colors(self, plot);
    }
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

    /// Returns `(control_radius, floating_radius, panel_radius)` in logical points.
    #[must_use]
    pub const fn radii(self) -> (f32, f32, f32) {
        match self {
            Self::Flat => (4.0, 8.0, 0.0),
            Self::Quiet => (8.0, 14.0, 0.0),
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
                bar_height: 28.0,
                control_height: 23.0,
                gap_lg: 7.0,
                gap_md: 5.0,
                gap_sm: 4.0,
                gap_xs: 3.0,
                menu_bar_height: 22.0,
                pad_md: 5.0,
                pad_sm: 4.0,
                rail_width: 36.0,
                splitter_width: 4.0,
                status_height: 21.0,
                tab_height: 23.0,
            },
            Density::Comfortable => Self {
                bar_height: 32.0,
                control_height: 26.0,
                gap_lg: 10.0,
                gap_md: 6.0,
                gap_sm: 5.0,
                gap_xs: 4.0,
                menu_bar_height: 24.0,
                pad_md: 8.0,
                pad_sm: 5.0,
                rail_width: 40.0,
                splitter_width: 4.0,
                status_height: 23.0,
                tab_height: 26.0,
            },
        }
    }
}

impl Default for SizeTokens {
    fn default() -> Self {
        Self::for_density(Density::Comfortable)
    }
}

impl ToEguiColor for Color {
    fn to_egui(self) -> Color32 {
        Color32::from_rgba_unmultiplied(self.red, self.green, self.blue, self.alpha)
    }
}

impl ToEguiColor for Rgba {
    fn to_egui(self) -> Color32 {
        rgba_to_color32(self)
    }
}

impl ToEguiStroke for Stroke {
    fn to_egui(self) -> EguiStroke {
        EguiStroke::new(self.width, self.color.to_egui())
    }
}

impl Tokens {
    /// Projects a [`craft_theme::Resolved`] token set directly into [`Tokens`] with zero color math.
    #[must_use]
    fn from_resolved(
        resolved: &Resolved,
        scheme: Scheme,
        brightness: Brightness,
        density: Density,
    ) -> Self {
        let colors = &resolved.tokens.color;
        let panel = rgba_to_color32(colors.surface.panel);
        let chrome = match scheme {
            Scheme::Flat => rgba_to_color32(colors.surface.chrome),
            Scheme::Quiet => panel,
        };
        let sunken = rgba_to_color32(colors.surface.sunken);

        Self {
            brightness,
            colors: ColorTokens {
                accent: AccentColors {
                    accent: rgba_to_color32(colors.accent.fill),
                    selected: rgba_to_color32(colors.state.selected),
                    strong: rgba_to_color32(colors.accent.indicator),
                },
                line: LineColors {
                    border: rgba_to_color32(colors.line.border),
                    button_edge: rgba_to_color32(colors.line.button_edge),
                    divider: rgba_to_color32(colors.line.divider),
                    field_edge: rgba_to_color32(colors.line.control_edge),
                    grip: rgba_to_color32(colors.line.grip),
                },
                state: StateColors {
                    hover: rgba_to_color32(colors.state.hover),
                    pressed: rgba_to_color32(colors.state.pressed),
                },
                status: StatusColors {
                    error: rgba_to_color32(colors.status.bad.text),
                    info: rgba_to_color32(colors.status.info.text),
                    success: rgba_to_color32(colors.status.good.text),
                    warning: rgba_to_color32(colors.status.warn.text),
                },
                surface: SurfaceColors {
                    button: rgba_to_color32(colors.surface.control),
                    canvas: rgba_to_color32(colors.surface.canvas),
                    chrome,
                    darker: rgba_to_color32(colors.surface.chrome),
                    field: sunken,
                    panel,
                    scrim: rgba_to_color32(colors.surface.scrim),
                    shade: sunken,
                },
                text: TextColors {
                    disabled: rgba_to_color32(colors.text.disabled),
                    muted: rgba_to_color32(colors.text.muted),
                    on_accent: rgba_to_color32(colors.text.on_accent_fill),
                    primary: rgba_to_color32(colors.text.normal),
                },
            },
            dark_mode: resolved.variant_used == Mode::Dark,
            density,
            scheme,
            shape: ShapeTokens::for_scheme(scheme),
            size: SizeTokens::for_density(density),
            typography: TypeTokens::from_base(resolved.tokens.typography.body.size),
        }
    }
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
            heading: body + 3.0,
            mono: (body - 0.5).max(8.0),
            small: (body - 2.0).max(8.0),
        }
    }
}

impl Default for TypeTokens {
    fn default() -> Self {
        Self::from_base(Self::DEFAULT_BASE)
    }
}

impl UiFont {
    /// All UI font options in canonical UI order.
    pub const ALL: [Self; 2] = [Self::Inter, Self::System];

    /// Returns the human-readable label for settings UI controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inter => "Inter",
            Self::System => "System",
        }
    }

    /// Returns the lowercase persistence identifier.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Inter => "inter",
            Self::System => "system",
        }
    }

    /// Maps this choice to its [`craft_theme::InterfaceFont`].
    #[must_use]
    pub const fn to_craft_interface_font(self) -> InterfaceFont {
        match self {
            Self::Inter => InterfaceFont::Suite,
            Self::System => InterfaceFont::System,
        }
    }
}

/// Applies `appearance` and `font_size` (in logical points) to `ctx`.
///
/// Resolves `theme_def` (or the Craft builtin selected by `appearance.brightness`) via
/// [`craft_theme::resolve`], updates the cached [`RootEnv`] (with [`EguiStyle::Theme`] and
/// [`NumberKeys::Bar`]), and synchronizes `egui` visuals, spacing, typography, and [`Tokens`].
pub fn apply_appearance(
    ctx: &egui::Context,
    theme_def: &ThemeDef,
    appearance: CraftAppearance,
    font_size: f32,
) {
    let (active_def, dark_mode, brightness) = appearance.brightness.map_or_else(
        || {
            let dark = default_mode_for(theme_def) == Mode::Dark;
            let tone = if dark {
                Brightness::MediumDark
            } else {
                Brightness::Light
            };
            (theme_def, dark, tone)
        },
        |tone| {
            (
                builtin_for_brightness(appearance.scheme, tone).unwrap_or(theme_def),
                tone.is_dark(),
                tone,
            )
        },
    );
    let active_def = with_rounded_rect_buttons(active_def);
    let app_sizes = luracs_app_sizes_for_font(font_size);
    let resolved = craft_theme::resolve_sized(
        &active_def,
        appearance.to_craft_appearance(dark_mode),
        None,
        &app_sizes,
    );
    let tokens =
        Tokens::from_resolved(&resolved, appearance.scheme, brightness, appearance.density);
    ensure_ui_fonts(ctx, appearance.ui_font);
    store_craft_root_env(ctx, active_def, dark_mode, appearance.density, font_size);
    apply_tokens_to_ctx(ctx, &tokens, font_size);
}

/// Applies a [`ResolvedPlotColors`] palette to a retained `rsplot::Plot1D` widget.
pub fn apply_plot_colors(colors: &ResolvedPlotColors, plot: &mut rsplot::Plot1D) {
    // NOTE: Opaque theme grid colors are softened to ~11% alpha of the axis color
    // so grid lines remain visually subordinate to spectrum traces.
    let grid = if colors.grid.alpha == 255 {
        Color32::from_rgba_unmultiplied(colors.axis.red, colors.axis.green, colors.axis.blue, 28)
    } else {
        colors.grid.to_egui()
    };
    plot.set_foreground_colors(colors.axis.to_egui(), grid);
    plot.set_background_colors(colors.background.to_egui(), colors.background.to_egui());
}

/// Applies persisted Craft appearance and font size from `theme_settings` to `ctx` on startup.
pub fn apply_startup_theme(
    ctx: &egui::Context,
    theme_def: &ThemeDef,
    theme_settings: &luracs_core::settings::Theme,
) {
    let font_size = f32::from(u16::try_from(theme_settings.font_size).unwrap_or(14));
    apply_appearance(
        ctx,
        theme_def,
        CraftAppearance::from_theme_settings(theme_settings),
        font_size,
    );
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
            // Keep linear glyph coverage (`Off`) in both dark and light modes to match the
            // crisp, dampened text weight of `c2dd4c79` without dark-mode `2c - c²` brightening.
            style.visuals.text_options.color_transfer_function =
                egui::epaint::FontColorTransferFunction::Off;
            style.spacing.item_spacing = egui::vec2(sz.gap_sm, sz.gap_sm);
            style.spacing.button_padding = egui::vec2(sz.pad_sm, sz.gap_xs);
            style.spacing.interact_size = egui::vec2(40.0, sz.control_height);
            style.spacing.window_margin = Margin::same(margin_i8(sz.pad_sm));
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

fn build_root_env(
    theme_def: ThemeDef,
    dark_mode: bool,
    density: Density,
    font_size: f32,
) -> RootEnv {
    let mode = if dark_mode {
        ModeChoice::Dark
    } else {
        ModeChoice::Light
    };
    let mut root = RootEnv::new()
        .library_theme(Arc::new(theme_def))
        .mode(mode)
        .density(density.to_craft_size());
    root.sizes = luracs_app_sizes_for_font(font_size);
    root.values.set(EguiStyle::Theme);
    root.values.set(NumberKeys::Bar);
    root.values.set(DocumentTabLook::Semibold);
    root.values.set(TabTitleWidth::Regular);
    root.values.set(IconGroupSeparator::Rule);
    root.values.set(TextToggleLook::new(ActiveLook::Accent));
    root.values.set(PrimaryButtonLook::Soft);
    root.values.set(OutlineButtonFill::Control);
    root.values.set(SegmentedLook::Framed);
    root.values.set(SwatchWidth::Chip);
    root.values.set(RadioDotSize::Compact);
    root.values.set(MenuMarkLook::Control);
    root.values.set(ToggleCheckSize::Medium);
    root.values.set(ProgressLook::Thick);
    root.values.set(StripeStart::First);
    root.values.set(ScrollBarSize::Thin);
    root
}

fn build_visuals(tokens: &Tokens) -> Visuals {
    let colors = &tokens.colors;
    let shape = &tokens.shape;
    let control_cr = corner_radius(shape.control_radius);
    let floating_cr = corner_radius(shape.floating_radius);

    let mut visuals = if tokens.dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.dark_mode = tokens.dark_mode;
    visuals.panel_fill = colors.surface.panel;
    visuals.window_fill = colors.surface.panel;
    visuals.faint_bg_color = colors.surface.darker;
    visuals.extreme_bg_color = colors.surface.field;
    visuals.weak_text_color = Some(colors.text.muted);
    visuals.window_stroke = EguiStroke::new(shape.stroke_width, colors.line.border);
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.window_corner_radius = floating_cr;
    visuals.menu_corner_radius = floating_cr;
    visuals.override_text_color = Some(colors.text.primary);
    visuals.hyperlink_color = colors.accent.accent;
    visuals.warn_fg_color = colors.status.warning;
    visuals.error_fg_color = colors.status.error;
    visuals.selection.bg_fill = colors.accent.selected;
    visuals.selection.stroke = EguiStroke::new(shape.stroke_width, colors.accent.accent);

    let make_widget_visuals = |fill, edge| WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: EguiStroke::new(shape.stroke_width, edge),
        fg_stroke: EguiStroke::new(shape.stroke_width, colors.text.primary),
        corner_radius: control_cr,
        expansion: 0.0,
    };
    visuals.widgets.noninteractive = make_widget_visuals(colors.surface.panel, colors.line.divider);
    visuals.widgets.inactive = make_widget_visuals(colors.surface.button, colors.line.button_edge);
    visuals.widgets.hovered = make_widget_visuals(colors.state.hover, colors.accent.accent);
    visuals.widgets.active = make_widget_visuals(colors.state.pressed, colors.accent.strong);
    visuals.widgets.open = make_widget_visuals(colors.state.hover, colors.accent.accent);
    visuals
}

fn builtin_for_brightness(scheme: Scheme, brightness: Brightness) -> Option<&'static ThemeDef> {
    let id = match (scheme, brightness) {
        (Scheme::Flat, Brightness::Dark | Brightness::Light) => "craft.artcraft",
        (Scheme::Flat, Brightness::MediumDark) => "craft.graphite",
        (Scheme::Flat, Brightness::MediumLight) => "craft.pro-light-gray",
        (Scheme::Quiet, Brightness::Dark) => "craft.studio",
        (Scheme::Quiet, Brightness::MediumDark) => "craft.vectorcraft-modern-medium",
        (Scheme::Quiet, Brightness::MediumLight | Brightness::Light) => "craft.soft",
    };
    craft_theme::builtins()
        .iter()
        .find(|theme| theme.id.as_str() == id)
        .or_else(|| craft_theme::builtins().first())
}

/// Converts an [`egui::Color32`] into a [`craft_theme::Rgba`].
#[must_use]
pub fn color32_to_rgba(color: Color32) -> Rgba {
    Rgba::from(color)
}

/// Converts an `egui::Color32` into a [`craft_theme::Srgba`].
#[must_use]
pub fn color32_to_srgba(color: Color32) -> craft_theme::Srgba {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    craft_theme::Srgba::new(
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        f32::from(alpha) / 255.0,
    )
}

fn corner_radius(radius: f32) -> CornerRadius {
    let clamped = radius.round().clamp(0.0, 255.0);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    CornerRadius::same(out)
}

/// Returns the active [`RootEnv`] cached on `ctx` by [`apply_appearance`] (with
/// [`EguiStyle::Theme`] and [`NumberKeys::Bar`] enabled), falling back to a dark Craft theme
/// when none has been applied yet.
#[must_use]
pub fn craft_root_env(ctx: &egui::Context) -> RootEnv {
    static DEFAULT_ROOT_ENV: OnceLock<RootEnv> = OnceLock::new();
    ctx.data(|data| data.get_temp::<RootEnv>(Id::unique(ROOT_ENV_DATA_KEY)))
        .unwrap_or_else(|| {
            DEFAULT_ROOT_ENV
                .get_or_init(|| {
                    let fallback;
                    let theme = if let Some(builtin) =
                        builtin_for_brightness(Scheme::Flat, Brightness::Dark)
                    {
                        builtin
                    } else {
                        fallback = luracs_core::theme::catppuccin_mocha();
                        &fallback
                    };
                    build_root_env(
                        with_rounded_rect_buttons(theme),
                        true,
                        Density::Comfortable,
                        14.0,
                    )
                })
                .clone()
        })
}

/// Ensures `ctx`'s installed [`UiFont`] stack matches `ui_font`, rebuilding the font stack only
/// when `ui_font` actually differs from the currently installed stack.
pub fn ensure_ui_fonts(ctx: &egui::Context, ui_font: UiFont) {
    let current = ctx.data(|data| data.get_temp::<UiFont>(installed_ui_font_id()));
    if current == Some(ui_font) || (current.is_none() && ui_font == UiFont::Inter) {
        return;
    }
    install_ui_fonts(ctx, ui_font);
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

/// Formats a Craft [`UiFont`] choice for persistence in `config.toml`.
#[must_use]
pub const fn format_craft_ui_font(ui_font: UiFont) -> &'static str {
    ui_font.slug()
}

/// Installs Craft's [`UiFonts`](craft_ui_contract::fonts::UiFonts) stack configured for `ui_font`
/// on `ctx` (including the bundled `lucide` icon font) and records `ui_font` as the active font
/// stack for `ctx`.
pub fn install_ui_fonts(ctx: &egui::Context, ui_font: UiFont) {
    use craft_ui_contract::fonts::{Emoji, FontRef, I18nScripts, UiFonts, noto_emoji};
    let mut emoji = Emoji::default();
    emoji.monochrome = noto_emoji();
    let mut stack = UiFonts::new(&I18nScripts)
        .interface_font(ui_font.to_craft_interface_font())
        .emoji(emoji)
        .stack();
    stack.insert(
        &FontRef::named(crate::widgets::icons::LUCIDE_FONT_FAMILY),
        0,
        crate::widgets::icons::LUCIDE_FONT_FAMILY,
        crate::widgets::icons::lucide_font_data(),
    );
    stack.install(ctx);
    ctx.data_mut(|data| {
        data.insert_temp(installed_ui_font_id(), ui_font);
    });
}

/// Returns the [`UiFont`] currently installed on `ctx` (defaults to [`UiFont::Inter`]).
#[must_use]
pub fn installed_ui_font(ctx: &egui::Context) -> UiFont {
    ctx.data(|data| data.get_temp::<UiFont>(installed_ui_font_id()))
        .unwrap_or(UiFont::Inter)
}

fn installed_ui_font_id() -> Id {
    Id::unique("luracs_egui::theme_egui::installed_ui_font")
}

/// Returns the shared [`craft_theme::AppSizes`] overrides used by `LuRaCs`.
///
/// Tightens overly airy padding, gaps, and bar heights across both [`Density::Comfortable`]
/// and [`Density::Compact`] while keeping every Craft typography role size and line height
/// identical in `Compact` so switching density changes only margins and chrome sizing, never
/// font sizes.
#[must_use]
pub fn luracs_app_sizes() -> Arc<AppSizes> {
    static SIZES: OnceLock<Arc<AppSizes>> = OnceLock::new();
    Arc::clone(SIZES.get_or_init(|| {
        let mut sizes = AppSizes::default();
        let mut put_comfortable = |key: &str, val: f32| {
            sizes
                .comfortable
                .insert(key.to_owned(), SizeValue::Number(val));
        };
        let mut put_compact = |key: &str, val: f32| {
            sizes.compact.insert(key.to_owned(), SizeValue::Number(val));
        };

        // Comfortable: crisp desktop margins without feeling cramped.
        put_comfortable("size.control.md", 26.0);
        put_comfortable("size.control.sm", 22.0);
        put_comfortable("size.row.item", 32.0);
        put_comfortable("size.bar.column", 36.0);
        put_comfortable("size.bar.tab", 26.0);
        put_comfortable("size.bar.options", 34.0);
        put_comfortable("size.bar.status", 24.0);
        put_comfortable("size.panel_header", 26.0);
        put_comfortable("size.pane.gap", 1.0);
        put_comfortable("size.length.number.md", 68.0);
        put_comfortable("size.length.number.sm", 56.0);
        put_comfortable("space.pad.regular", 8.0);
        put_comfortable("space.pad.roomy", 12.0);
        put_comfortable("space.pad.control", 6.0);
        put_comfortable("space.pad.segment", 10.0);
        put_comfortable("space.pad.chip", 5.0);
        put_comfortable("space.gap.section", 10.0);
        put_comfortable("space.gap.item", 6.0);
        put_comfortable("space.gap.stack", 6.0);
        put_comfortable("space.gap.inline", 5.0);
        put_comfortable("space.gap.row", 4.0);

        // Compact: tighter margins/padding/chrome heights while preserving Comfortable typography.
        put_compact("size.control.md", 23.0);
        put_compact("size.control.sm", 20.0);
        put_compact("size.row.item", 27.0);
        put_compact("size.bar.column", 32.0);
        put_compact("size.bar.tab", 23.0);
        put_compact("size.bar.options", 30.0);
        put_compact("size.bar.status", 21.0);
        put_compact("size.panel_header", 23.0);
        put_compact("size.pane.gap", 1.0);
        put_compact("size.length.number.md", 58.0);
        put_compact("size.length.number.sm", 48.0);
        put_compact("space.pad.regular", 5.0);
        put_compact("space.pad.roomy", 8.0);
        put_compact("space.pad.control", 4.0);
        put_compact("space.pad.segment", 7.0);
        put_compact("space.pad.chip", 3.0);
        put_compact("space.gap.section", 6.0);
        put_compact("space.gap.item", 4.0);
        put_compact("space.gap.stack", 4.0);
        put_compact("space.gap.inline", 4.0);
        put_compact("space.gap.row", 3.0);

        // INVARIANT: Lock every Compact typography role to Comfortable's size and line height
        // so Compact density reduces margins/padding only and never shrinks font sizes.
        let comfy_typo = craft_theme::sizes::builtin(Size::Comfortable)
            .base
            .typography;
        for (role, style) in [
            ("body", comfy_typo.body),
            ("body_large", comfy_typo.body_large),
            ("body_strong", comfy_typo.body_strong),
            ("caption", comfy_typo.caption),
            ("display", comfy_typo.display),
            ("heading", comfy_typo.heading),
            ("label", comfy_typo.label),
            ("message_body", comfy_typo.message_body),
            ("message_title", comfy_typo.message_title),
            ("mono", comfy_typo.mono),
            ("page_title", comfy_typo.page_title),
            ("title", comfy_typo.title),
        ] {
            put_compact(&format!("typography.{role}.size"), style.size);
            put_compact(&format!("typography.{role}.line_height"), style.line_height);
        }

        Arc::new(sizes)
    }))
}

/// Returns [`luracs_app_sizes`] with all Craft typography roles (and bar/control heights when
/// scaling up) scaled proportionally to `font_size` (relative to the `14.0 pt` default).
#[must_use]
pub fn luracs_app_sizes_for_font(font_size: f32) -> Arc<AppSizes> {
    let base = luracs_app_sizes();
    if !font_size.is_finite() || (font_size - 14.0).abs() < 0.01 {
        return base;
    }
    let scale = font_size.clamp(8.0, 48.0) / 14.0;
    let chrome_scale = scale.max(1.0);
    let mut sizes = (*base).clone();

    let comfy_typo = craft_theme::sizes::builtin(Size::Comfortable)
        .base
        .typography;
    for (role, style) in [
        ("body", comfy_typo.body),
        ("body_large", comfy_typo.body_large),
        ("body_strong", comfy_typo.body_strong),
        ("caption", comfy_typo.caption),
        ("display", comfy_typo.display),
        ("heading", comfy_typo.heading),
        ("label", comfy_typo.label),
        ("message_body", comfy_typo.message_body),
        ("message_title", comfy_typo.message_title),
        ("mono", comfy_typo.mono),
        ("page_title", comfy_typo.page_title),
        ("title", comfy_typo.title),
    ] {
        let size_key = format!("typography.{role}.size");
        let lh_key = format!("typography.{role}.line_height");
        let scaled_size = (style.size * scale).clamp(8.0, 72.0);
        let scaled_lh = (style.line_height * scale).clamp(10.0, 96.0);
        for map in [&mut sizes.comfortable, &mut sizes.compact] {
            map.insert(size_key.clone(), SizeValue::Number(scaled_size));
            map.insert(lh_key.clone(), SizeValue::Number(scaled_lh));
        }
    }

    for key in [
        "size.control.md",
        "size.control.sm",
        "size.row.item",
        "size.bar.tab",
        "size.bar.options",
        "size.bar.status",
        "size.panel_header",
    ] {
        for map in [&mut sizes.comfortable, &mut sizes.compact] {
            if let Some(SizeValue::Number(val)) = map.get_mut(key) {
                *val = (*val * chrome_scale).round();
            }
        }
    }

    Arc::new(sizes)
}

fn margin_i8(value: f32) -> i8 {
    let clamped = value.round().clamp(-128.0, 127.0);
    if clamped < 0.0 {
        let mag = (-clamped).clamp(0.0, 127.0);
        let mut out = 0_i8;
        for bit in (0_u8..7_u8).rev() {
            let candidate = out | (1_i8 << bit);
            if f32::from(candidate) <= mag {
                out = candidate;
            }
        }
        out.saturating_neg()
    } else {
        let mut out = 0_i8;
        for bit in (0_u8..7_u8).rev() {
            let candidate = out | (1_i8 << bit);
            if f32::from(candidate) <= clamped {
                out = candidate;
            }
        }
        out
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

/// Parses a persisted Craft UI font string (`"inter"` or `"system"`).
///
/// Defaults to [`UiFont::Inter`] when absent or unrecognised.
#[must_use]
pub fn parse_craft_ui_font(raw: Option<&str>) -> UiFont {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("system") => UiFont::System,
        _ => UiFont::Inter,
    }
}

/// Resolves a [`Tokens`] view for `(scheme, brightness)` at [`Density::Comfortable`].
#[must_use]
pub fn resolve_tokens(scheme: Scheme, brightness: Brightness) -> Tokens {
    let fallback;
    let builtin = if let Some(found) = builtin_for_brightness(scheme, brightness) {
        found
    } else {
        fallback = luracs_core::theme::catppuccin_mocha();
        &fallback
    };
    let theme = with_rounded_rect_buttons(builtin);
    let appearance = Appearance {
        mode: brightness.to_craft_mode(),
        contrast: Contrast::Standard,
        size: Density::Comfortable.to_craft_size(),
        text_size: TextSize::Small,
        reduced_motion: false,
    };
    let resolved = craft_theme::resolve_sized(&theme, appearance, None, &luracs_app_sizes());
    Tokens::from_resolved(&resolved, scheme, brightness, Density::Comfortable)
}

/// Converts a [`craft_theme::Rgba`] into an [`egui::Color32`].
#[must_use]
pub fn rgba_to_color32(rgba: Rgba) -> Color32 {
    let [red, green, blue, alpha] = rgba.0;
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

/// Converts a [`craft_theme::Srgba`] into an `egui::Color32`.
#[must_use]
pub fn srgba_to_color32(color: craft_theme::Srgba) -> Color32 {
    let [red, green, blue, alpha] = color.to_rgba().0;
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

fn store_craft_root_env(
    ctx: &egui::Context,
    theme_def: ThemeDef,
    dark_mode: bool,
    density: Density,
    font_size: f32,
) {
    let root = build_root_env(theme_def, dark_mode, density, font_size);
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique(ROOT_ENV_DATA_KEY), root);
    });
}

/// Retrieves the active [`Tokens`] stored in `ctx`, falling back to
/// `resolve_tokens(Scheme::Flat, Brightness::MediumDark)`.
#[must_use]
pub fn tokens_from_ctx(ctx: &egui::Context) -> Tokens {
    static DEFAULT_TOKENS: OnceLock<Tokens> = OnceLock::new();
    ctx.data(|data| data.get_temp::<Tokens>(tokens_storage_id()))
        .unwrap_or_else(|| {
            *DEFAULT_TOKENS.get_or_init(|| resolve_tokens(Scheme::Flat, Brightness::MediumDark))
        })
}

fn tokens_storage_id() -> Id {
    Id::unique("luracs_egui::theme_egui::active_tokens")
}

/// Overrides `shape.radius.button` to crisp 4 px rounded rectangles so buttons never render as pills.
fn with_rounded_rect_buttons(theme_def: &ThemeDef) -> ThemeDef {
    let mut def = theme_def.clone();
    let mut shape = def.shape.unwrap_or(craft_theme::ShapeSeed {
        radius: None,
        radius_offset: None,
        edge: None,
        knob: None,
        wells: None,
    });
    let mut radius = shape.radius.unwrap_or_default();
    radius.button = Some(4.0);
    shape.radius = Some(radius);
    def.shape = Some(shape);
    def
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
                let ratio = craft_theme::contrast::contrast_ratio(
                    color32_to_rgba(tokens.colors.text.primary),
                    color32_to_rgba(tokens.colors.surface.panel),
                );
                assert!(
                    ratio >= 4.5_f64,
                    "expected text/panel contrast >= 4.5 for {scheme:?}/{brightness:?}, got {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn apply_appearance_keeps_linear_font_transfer_curve_across_dark_and_light() {
        let linear = egui::epaint::FontColorTransferFunction::Off;

        let dark = catppuccin_mocha();
        let light = catppuccin_latte();
        let ctx = egui::Context::default();
        crate::install_craft_runtime(&ctx);

        apply_appearance(&ctx, &dark, CraftAppearance::default(), 14.0);
        assert_eq!(
            ctx.style_of(Theme::Dark)
                .visuals
                .text_options
                .color_transfer_function,
            linear
        );
        assert_eq!(
            ctx.style_of(Theme::Light)
                .visuals
                .text_options
                .color_transfer_function,
            linear
        );

        let run_craft_pass = |target_ctx: &egui::Context| {
            craft_ui_contract::runtime::frame::set_input(
                target_ctx,
                craft_ui_contract::runtime::frame::FrameInput::new(craft_root_env(target_ctx)),
            );
            target_ctx
                .run_ui(egui::RawInput::default(), |_ui| {})
                .textures_delta
                .clear();
        };

        run_craft_pass(&ctx);
        assert_eq!(
            ctx.global_style()
                .visuals
                .text_options
                .color_transfer_function,
            linear
        );

        apply_appearance(&ctx, &light, CraftAppearance::default(), 14.0);
        run_craft_pass(&ctx);
        assert_eq!(
            ctx.global_style()
                .visuals
                .text_options
                .color_transfer_function,
            linear
        );

        apply_appearance(&ctx, &dark, CraftAppearance::default(), 14.0);
        run_craft_pass(&ctx);
        assert_eq!(
            ctx.global_style()
                .visuals
                .text_options
                .color_transfer_function,
            linear
        );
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
            Color32::from_rgb(0x1e, 0x1e, 0x2e)
        );
        assert_eq!(
            tokens.colors.accent.accent,
            Color32::from_rgb(0xcb, 0xa6, 0xf7)
        );
        assert_eq!(tokens.typography.body, 14.0);

        let style = ctx.style_of(Theme::Dark);
        assert_eq!(style.visuals.window_shadow, Shadow::NONE);
        assert_eq!(style.visuals.popup_shadow, Shadow::NONE);
        assert_eq!(style.spacing.scroll.bar_width, 6.0);
    }

    #[test]
    fn apply_appearance_switches_between_bundled_inter_and_system_ui_fonts() {
        let has_system_face = craft_ui_contract::fonts::system_ui_face().is_some();
        let dark = catppuccin_mocha();
        let ctx = egui::Context::default();
        crate::install_craft_runtime(&ctx);

        let semibold_family = egui::FontFamily::Name(craft_ui_contract::fonts::SEMIBOLD.into());
        let read_heads = |target_ctx: &egui::Context| {
            target_ctx
                .run_ui(egui::RawInput::default(), |_ui| {})
                .textures_delta
                .clear();
            target_ctx.fonts(|fonts| {
                let defs = fonts.definitions();
                (
                    defs.families
                        .get(&egui::FontFamily::Proportional)
                        .and_then(|chain| chain.first())
                        .cloned(),
                    defs.families
                        .get(&semibold_family)
                        .and_then(|chain| chain.first())
                        .cloned(),
                    defs.families
                        .get(&egui::FontFamily::Monospace)
                        .and_then(|chain| chain.first())
                        .cloned(),
                )
            })
        };

        assert_eq!(installed_ui_font(&ctx), UiFont::Inter);
        let (prop, semi, mono) = read_heads(&ctx);
        assert_eq!(prop.as_deref(), Some("Inter-Regular"));
        assert_eq!(semi.as_deref(), Some("Inter-SemiBold"));
        assert_eq!(mono.as_deref(), Some("Hack"));

        // Switch to OS system UI font.
        apply_appearance(
            &ctx,
            &dark,
            CraftAppearance {
                ui_font: UiFont::System,
                ..Default::default()
            },
            14.0,
        );
        assert_eq!(installed_ui_font(&ctx), UiFont::System);
        let (prop_sys, semi_sys, mono_sys) = read_heads(&ctx);
        if has_system_face {
            assert_eq!(
                prop_sys.as_deref(),
                Some(craft_ui_contract::fonts::SYSTEM_UI_REGULAR)
            );
            assert_eq!(
                semi_sys.as_deref(),
                Some(craft_ui_contract::fonts::SYSTEM_UI_SEMIBOLD)
            );
        } else {
            assert_eq!(prop_sys.as_deref(), Some("Inter-Regular"));
            assert_eq!(semi_sys.as_deref(), Some("Inter-SemiBold"));
        }
        assert_eq!(mono_sys.as_deref(), Some("Hack"));

        // Switch back to bundled Inter.
        apply_appearance(&ctx, &dark, CraftAppearance::default(), 14.0);
        assert_eq!(installed_ui_font(&ctx), UiFont::Inter);
        let (prop_back, semi_back, mono_back) = read_heads(&ctx);
        assert_eq!(prop_back.as_deref(), Some("Inter-Regular"));
        assert_eq!(semi_back.as_deref(), Some("Inter-SemiBold"));
        assert_eq!(mono_back.as_deref(), Some("Hack"));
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

        let quiet_compact = CraftAppearance {
            brightness: None,
            density: Density::Compact,
            scheme: Scheme::Quiet,
            ui_font: UiFont::Inter,
        };
        apply_appearance(&ctx, &dark, quiet_compact, 16.0);
        let compact_tokens = tokens_from_ctx(&ctx);
        assert_eq!(compact_tokens.scheme, Scheme::Quiet);
        assert_eq!(compact_tokens.shape.control_radius, 8.0);
        assert_eq!(compact_tokens.shape.floating_radius, 14.0);
        assert_eq!(compact_tokens.density, Density::Compact);
        assert_eq!(compact_tokens.size.rail_width, 36.0);
        assert_eq!(compact_tokens.typography.body, 16.0);
        assert!(compact_tokens.dark_mode);

        apply_appearance(&ctx, &light, quiet_compact, 16.0);
        let light_tokens = tokens_from_ctx(&ctx);
        assert!(!light_tokens.dark_mode);
        assert_eq!(
            light_tokens.colors.surface.panel,
            Color32::from_rgb(0xef, 0xf1, 0xf5)
        );

        let override_light = CraftAppearance {
            brightness: Some(Brightness::Light),
            density: Density::Comfortable,
            scheme: Scheme::Quiet,
            ui_font: UiFont::Inter,
        };
        apply_appearance(&ctx, &dark, override_light, 14.0);
        let override_tokens = tokens_from_ctx(&ctx);
        assert_eq!(override_tokens.brightness, Brightness::Light);
        assert_eq!(override_tokens.density, Density::Comfortable);
        assert!(!override_tokens.dark_mode);
    }

    #[test]
    fn color_and_stroke_roundtrip_between_domain_and_egui() {
        let opaque = Color::from_rgb(12, 34, 56);
        assert_eq!(opaque.to_egui().to_domain(), opaque);

        let translucent = Color::from_rgba_unmultiplied(120, 180, 240, 128);
        let rt = translucent.to_egui().to_domain();
        assert_eq!(rt.alpha, 128);
        assert!(rt.red.abs_diff(translucent.red) <= 1);
        assert!(rt.green.abs_diff(translucent.green) <= 1);
        assert!(rt.blue.abs_diff(translucent.blue) <= 1);

        let stroke = Stroke::new(1.5, Color::RED).to_egui();
        assert_eq!(stroke.width, 1.5);
        assert_eq!(stroke.color, Color::RED.to_egui());

        let srgba = color32_to_srgba(Color32::from_rgba_unmultiplied(64, 128, 192, 255));
        let back = srgba_to_color32(srgba);
        assert_eq!(back.a(), 255);
    }

    #[test]
    fn compact_density_preserves_typography_and_reduces_only_margins() {
        let sizes = luracs_app_sizes();
        let theme = catppuccin_mocha();
        let comfy = craft_theme::resolve_sized(
            &theme,
            Appearance {
                mode: Mode::Dark,
                contrast: Contrast::Standard,
                size: Size::Comfortable,
                text_size: TextSize::Small,
                reduced_motion: false,
            },
            None,
            &sizes,
        );
        let compact = craft_theme::resolve_sized(
            &theme,
            Appearance {
                mode: Mode::Dark,
                contrast: Contrast::Standard,
                size: Size::Compact,
                text_size: TextSize::Small,
                reduced_motion: false,
            },
            None,
            &sizes,
        );

        assert_eq!(
            compact.tokens.typography, comfy.tokens.typography,
            "Compact density must keep all typography font sizes and line heights identical to Comfortable"
        );
        assert!(compact.tokens.space.pad.regular < comfy.tokens.space.pad.regular);
        assert!(compact.tokens.space.gap.item < comfy.tokens.space.gap.item);
        assert!(compact.tokens.space.gap.section < comfy.tokens.space.gap.section);
        assert!(compact.tokens.size.control.md < comfy.tokens.size.control.md);

        let ctx = egui::Context::default();
        apply_appearance(
            &ctx,
            &theme,
            CraftAppearance {
                density: Density::Compact,
                ..Default::default()
            },
            14.0,
        );
        assert_eq!(craft_root_env(&ctx).sizes, sizes);
        assert_eq!(tokens_from_ctx(&ctx).typography.body, 14.0);
    }

    #[test]
    fn craft_appearance_settings_roundtrip() {
        for scheme in Scheme::ALL {
            assert_eq!(
                parse_craft_scheme(Some(format_craft_scheme(scheme))),
                scheme
            );
        }
        assert_eq!(parse_craft_scheme(None), Scheme::Flat);
        assert_eq!(parse_craft_scheme(Some("unknown")), Scheme::Flat);

        for brightness in Brightness::ALL {
            let formatted =
                format_craft_brightness(Some(brightness)).expect("brightness slug exists");
            assert_eq!(parse_craft_brightness(Some(formatted)), Some(brightness));
        }
        assert_eq!(format_craft_brightness(None), None);
        assert_eq!(parse_craft_brightness(None), None);
        assert_eq!(parse_craft_brightness(Some("unknown")), None);
    }

    #[test]
    fn craft_appearance_density_and_font_roundtrip() {
        for density in Density::ALL {
            assert_eq!(
                parse_craft_density(Some(format_craft_density(density))),
                density
            );
        }
        assert_eq!(parse_craft_density(None), Density::Comfortable);
        assert_eq!(parse_craft_density(Some("unknown")), Density::Comfortable);

        for ui_font in UiFont::ALL {
            assert_eq!(
                parse_craft_ui_font(Some(format_craft_ui_font(ui_font))),
                ui_font
            );
        }
        assert_eq!(parse_craft_ui_font(None), UiFont::Inter);
        assert_eq!(parse_craft_ui_font(Some("unknown")), UiFont::Inter);
    }

    #[test]
    fn craft_appearance_startup_restore_and_plot_colors() {
        let appearance = CraftAppearance {
            brightness: Some(Brightness::MediumDark),
            density: Density::Compact,
            scheme: Scheme::Flat,
            ui_font: UiFont::System,
        };
        let mut theme_cfg = luracs_core::settings::Theme {
            font_size: 13,
            ..Default::default()
        };
        appearance.write_to_theme_settings(&mut theme_cfg);
        assert_eq!(CraftAppearance::from_theme_settings(&theme_cfg), appearance);

        let dark_def = catppuccin_mocha();
        let ctx_dark = egui::Context::default();
        apply_startup_theme(&ctx_dark, &dark_def, &theme_cfg);
        let tokens_dark = tokens_from_ctx(&ctx_dark);
        assert_eq!(tokens_dark.scheme, Scheme::Flat);
        assert_eq!(tokens_dark.brightness, Brightness::MediumDark);
        assert_eq!(tokens_dark.density, Density::Compact);
        assert_eq!(tokens_dark.typography.body, 13.0);
        assert!(tokens_dark.dark_mode);
        assert_eq!(installed_ui_font(&ctx_dark), UiFont::System);
        let resolved_dark = craft_theme::resolve_sized(
            &with_rounded_rect_buttons(&dark_def),
            appearance.to_craft_appearance(true),
            None,
            &luracs_app_sizes(),
        );
        assert_eq!(resolved_dark.tokens.shape.radius.button, 4.0);

        let mgr = luracs_core::theme::ThemeManager::in_memory(None);
        let plot_colors = mgr.resolved_plot_colors();
        assert_ne!(plot_colors.axis, plot_colors.background);
        let apply_ext: fn(&ResolvedPlotColors, &mut rsplot::Plot1D) =
            ResolvedPlotColorsExt::apply_to;
        let apply_free: fn(&ResolvedPlotColors, &mut rsplot::Plot1D) = apply_plot_colors;
        assert!(!std::ptr::fn_addr_eq(apply_ext, apply_free));
    }

    #[test]
    fn craft_root_env_sets_theme_mode_density_and_app_values() {
        let ctx = egui::Context::default();
        let fallback = craft_root_env(&ctx);
        assert!(!fallback.values.is_empty());
        assert_eq!(fallback.mode, ModeChoice::Dark);
        assert_eq!(fallback.density, Size::Comfortable);

        let light = catppuccin_latte();
        apply_appearance(
            &ctx,
            &light,
            CraftAppearance {
                brightness: None,
                density: Density::Compact,
                scheme: Scheme::Flat,
                ui_font: UiFont::Inter,
            },
            14.0,
        );
        let applied = craft_root_env(&ctx);
        assert!(!applied.values.is_empty());
        assert_eq!(applied.theme_id(), &light.id);
        assert_eq!(applied.mode, ModeChoice::Light);
        assert_eq!(applied.density, Size::Compact);
    }
}
