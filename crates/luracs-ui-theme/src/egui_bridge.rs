//! Bridge between Craft [`Tokens`] and `egui`.
//!
//! Converts resolved tokens into zero-shadow [`egui::Visuals`], synchronizes both `egui` theme
//! slots, and caches the active [`Tokens`] inside `egui::Context` temporary storage.

use egui::{
    Color32, CornerRadius, FontId, Id, Margin, Stroke, TextStyle, Theme, ThemePreference, Visuals,
    epaint::Shadow, style::ScrollStyle,
};

use crate::palettes::{Brightness, Scheme};
use crate::tokens::{
    AccentColors, ColorTokens, Density, LineColors, ShapeTokens, SizeTokens, StateColors,
    StatusColors, SurfaceColors, TextColors, Tokens, TypeTokens, readable_on, resolve_tokens,
};

/// Custom color palette input for synthesizing Craft [`Tokens`] from user or legacy themes
/// (e.g., `LuRaCs` `ThemeDefinition` palettes such as Catppuccin).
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

/// Applies [`Tokens`] and `font_size` to `ctx` across both `Theme::Dark` and `Theme::Light` slots.
///
/// Configures crisp zero-shadow visuals, Craft spacing, thin scrollbars, typography styles, and
/// caches the active [`Tokens`] in `ctx` temp data for retrieval via [`tokens_from_ctx`].
///
/// # Examples
///
/// ```
/// use luracs_ui_theme::{Brightness, Scheme, apply_tokens_to_ctx, resolve_tokens, tokens_from_ctx};
///
/// let ctx = egui::Context::default();
/// let tokens = resolve_tokens(Scheme::Flat, Brightness::Dark);
/// apply_tokens_to_ctx(&ctx, &tokens, 13.5);
///
/// assert_eq!(tokens_from_ctx(&ctx).brightness, Brightness::Dark);
/// ```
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

    // NOTE: Populate both `Theme::Dark` and `Theme::Light` slots so any widget or OS theme
    // callback reading the non-preferred slot cannot flash stock `egui` defaults.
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

    // NOTE: Craft relies on crisp 1 pt borders rather than drop shadows or hover-inflation,
    // so shadows are disabled and all widget `expansion` values are forced to `0.0`.
    v.window_stroke = Stroke::new(s.stroke_width, c.line.border);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.window_corner_radius = floating_cr;
    v.menu_corner_radius = floating_cr;

    // NOTE: Override text color globally so stock `egui` widgets inherit the exact palette ink
    // instead of `Visuals::dark`/`Visuals::light` defaults.
    v.override_text_color = Some(c.text.primary);
    v.hyperlink_color = c.accent.accent;
    v.warn_fg_color = c.status.warning;
    v.error_fg_color = c.status.error;

    v.selection.bg_fill = c.accent.selected;
    v.selection.stroke = Stroke::new(s.stroke_width, c.accent.accent);

    v.widgets.noninteractive.bg_fill = c.surface.panel;
    v.widgets.noninteractive.weak_bg_fill = c.surface.panel;
    v.widgets.noninteractive.bg_stroke = Stroke::new(s.stroke_width, c.line.divider);
    v.widgets.noninteractive.fg_stroke = Stroke::new(s.stroke_width, c.text.primary);
    v.widgets.noninteractive.corner_radius = control_cr;
    v.widgets.noninteractive.expansion = 0.0;

    v.widgets.inactive.bg_fill = c.surface.button;
    v.widgets.inactive.weak_bg_fill = c.surface.button;
    v.widgets.inactive.bg_stroke = Stroke::new(s.stroke_width, c.line.button_edge);
    v.widgets.inactive.fg_stroke = Stroke::new(s.stroke_width, c.text.primary);
    v.widgets.inactive.corner_radius = control_cr;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = c.state.hover;
    v.widgets.hovered.weak_bg_fill = c.state.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(s.stroke_width, c.accent.accent);
    v.widgets.hovered.fg_stroke = Stroke::new(s.stroke_width, c.text.primary);
    v.widgets.hovered.corner_radius = control_cr;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = c.state.pressed;
    v.widgets.active.weak_bg_fill = c.state.pressed;
    v.widgets.active.bg_stroke = Stroke::new(s.stroke_width, c.accent.strong);
    v.widgets.active.fg_stroke = Stroke::new(s.stroke_width, c.text.primary);
    v.widgets.active.corner_radius = control_cr;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = c.state.hover;
    v.widgets.open.weak_bg_fill = c.state.hover;
    v.widgets.open.bg_stroke = Stroke::new(s.stroke_width, c.accent.accent);
    v.widgets.open.fg_stroke = Stroke::new(s.stroke_width, c.text.primary);
    v.widgets.open.corner_radius = control_cr;
    v.widgets.open.expansion = 0.0;

    v
}

const fn corner_radius(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.clamp(0.0, 255.0).round() as u8)
}

/// Linearly blend two sRGB colors by `t` in `[0.0, 1.0]`.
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

/// Retrieves the active [`Tokens`] stored in `ctx`, falling back to
/// `resolve_tokens(Scheme::Flat, Brightness::MediumDark)` if [`apply_tokens_to_ctx`]
/// has not been called yet.
#[must_use]
pub fn tokens_from_ctx(ctx: &egui::Context) -> Tokens {
    ctx.data(|data| data.get_temp::<Tokens>(tokens_storage_id()))
        .unwrap_or_else(|| resolve_tokens(Scheme::Flat, Brightness::MediumDark))
}

/// Synthesizes a complete Craft [`Tokens`] set from custom theme colors while preserving
/// Craft's [`Scheme`] geometry, spacing, and typography metrics.
#[must_use]
pub fn tokens_from_custom_colors(scheme: Scheme, dark_mode: bool, custom: CustomColors) -> Tokens {
    let brightness = if dark_mode {
        Brightness::MediumDark
    } else {
        Brightness::Light
    };

    // NOTE: Derive missing Craft surface/state slots via sRGB interpolation so arbitrary user
    // palettes preserve consistent contrast hierarchy without hand-authored 19-slot tables.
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

fn tokens_storage_id() -> Id {
    Id::unique("luracs_ui_theme::active_tokens")
}
