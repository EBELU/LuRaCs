//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}` and `luracs_core::theme`.

use eframe::egui;
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, ThemeManager, ThemeResult, Variant};
use luracs_domain::{Color, Stroke};
use luracs_ui_theme::{
    Brightness, CustomColors, Density, Scheme, ShapeTokens, SizeTokens, Tokens,
    apply_tokens_to_ctx, resolve_tokens_with_density, tokens_from_ctx, tokens_from_custom_colors,
};

pub trait ToEguiColor {
    fn to_egui(self) -> egui::Color32;
}

impl ToEguiColor for Color {
    fn to_egui(self) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r, self.g, self.b, self.a)
    }
}

pub trait FromEguiColor {
    fn to_domain(self) -> Color;
}

impl FromEguiColor for egui::Color32 {
    fn to_domain(self) -> Color {
        let [r, g, b, a] = self.to_srgba_unmultiplied();
        Color::from_rgba_unmultiplied(r, g, b, a)
    }
}

pub trait ToEguiStroke {
    fn to_egui(self) -> egui::Stroke;
}

impl ToEguiStroke for Stroke {
    fn to_egui(self) -> egui::Stroke {
        egui::Stroke::new(self.width, self.color.to_egui())
    }
}

pub trait ResolvedPlotColorsExt {
    fn apply_to(&self, plot: &mut rsplot::Plot1D);
}

impl ResolvedPlotColorsExt for ResolvedPlotColors {
    fn apply_to(&self, plot: &mut rsplot::Plot1D) {
        apply_plot_colors(self, plot);
    }
}

pub trait ThemeManagerExt {
    fn apply(&mut self, ui: &egui::Ui, name: &str) -> ThemeResult<()>;
    fn apply_current(&mut self, ctx: &egui::Context) -> ThemeResult<()>;
    fn apply_visuals(&self, ctx: &egui::Context);
}

impl ThemeManagerExt for ThemeManager {
    fn apply(&mut self, ui: &egui::Ui, name: &str) -> ThemeResult<()> {
        apply_theme_by_name(self, ui.ctx(), name)
    }

    fn apply_current(&mut self, ctx: &egui::Context) -> ThemeResult<()> {
        apply_current_theme(self, ctx)
    }

    fn apply_visuals(&self, ctx: &egui::Context) {
        apply_theme_to_ctx(self.current(), ctx);
    }
}

/// Apply a [`ResolvedPlotColors`] palette to a retained `rsplot::Plot1D` widget.
pub fn apply_plot_colors(colors: &ResolvedPlotColors, plot: &mut rsplot::Plot1D) {
    let grid = if colors.grid.a == 255 {
        egui::Color32::from_rgba_unmultiplied(colors.axis.r, colors.axis.g, colors.axis.b, 28)
    } else {
        colors.grid.to_egui()
    };
    plot.set_foreground_colors(colors.axis.to_egui(), grid);
    plot.set_background_colors(colors.background.to_egui(), colors.background.to_egui());
}

fn craft_scheme_storage_id() -> egui::Id {
    egui::Id::unique("luracs_egui::craft_scheme")
}

fn craft_brightness_storage_id() -> egui::Id {
    egui::Id::unique("luracs_egui::craft_brightness")
}

fn craft_density_storage_id() -> egui::Id {
    egui::Id::unique("luracs_egui::craft_density")
}

/// Return the currently selected Craft surface [`Scheme`] for `ctx` (defaults to [`Scheme::Flat`]).
#[must_use]
pub fn active_craft_scheme(ctx: &egui::Context) -> Scheme {
    ctx.data(|d| d.get_temp::<Scheme>(craft_scheme_storage_id()))
        .unwrap_or(Scheme::Flat)
}

/// Return the currently selected Craft [`Brightness`] override for `ctx`, or `None` when using the
/// active theme's own palette.
#[must_use]
pub fn active_craft_brightness(ctx: &egui::Context) -> Option<Brightness> {
    ctx.data(|d| d.get_temp::<Option<Brightness>>(craft_brightness_storage_id()))
        .flatten()
}

/// Return the currently selected Craft UI [`Density`] for `ctx` (defaults to [`Density::Comfortable`]).
#[must_use]
pub fn active_craft_density(ctx: &egui::Context) -> Density {
    ctx.data(|d| d.get_temp::<Density>(craft_density_storage_id()))
        .unwrap_or(Density::Comfortable)
}

/// Parse a persisted Craft surface scheme string (`"flat"` | `"quiet"`), defaulting to
/// [`Scheme::Flat`] when absent or unrecognised.
#[must_use]
pub fn parse_craft_scheme(raw: Option<&str>) -> Scheme {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("quiet") => Scheme::Quiet,
        _ => Scheme::Flat,
    }
}

/// Format a Craft surface [`Scheme`] for persistence in `settings.json`.
#[must_use]
pub const fn format_craft_scheme(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Flat => "flat",
        Scheme::Quiet => "quiet",
    }
}

/// Parse a persisted Craft brightness tone string
/// (`"dark"` | `"medium_dark"` | `"medium_light"` | `"light"`).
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

/// Format an optional Craft [`Brightness`] override for persistence in `settings.json`.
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

/// Parse a persisted Craft UI density string (`"compact"` | `"comfortable"`), defaulting to
/// [`Density::Comfortable`] when absent or unrecognised.
#[must_use]
pub fn parse_craft_density(raw: Option<&str>) -> Density {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("compact") => Density::Compact,
        _ => Density::Comfortable,
    }
}

/// Format a Craft UI [`Density`] for persistence in `settings.json`.
#[must_use]
pub const fn format_craft_density(density: Density) -> &'static str {
    density.slug()
}

/// Apply persisted Craft scheme/brightness/density settings from `theme_settings` together with
/// `theme_def` to `ctx` on application startup.
pub fn apply_startup_theme(
    theme_def: &ThemeDefinition,
    theme_settings: &luracs_core::settings::Theme,
    ctx: &egui::Context,
) {
    let scheme = parse_craft_scheme(theme_settings.craft_scheme.as_deref());
    let brightness = parse_craft_brightness(theme_settings.craft_brightness.as_deref());
    let density = parse_craft_density(theme_settings.craft_density.as_deref());
    let font_size = theme_settings.font_size as f32;
    apply_craft_appearance(Some(theme_def), ctx, scheme, brightness, density, font_size);
}

/// Store `scheme` in `ctx` and immediately re-apply `theme` (or the active Craft palette when
/// `theme` is `None`) using the new Craft [`Scheme`].
pub fn set_craft_scheme(theme: Option<&ThemeDefinition>, ctx: &egui::Context, scheme: Scheme) {
    let font_size = current_body_font_size(ctx);
    let brightness = active_craft_brightness(ctx);
    let density = active_craft_density(ctx);
    apply_craft_appearance(theme, ctx, scheme, brightness, density, font_size);
}

/// Store `density` in `ctx` and immediately re-apply `theme` using the new Craft [`Density`].
pub fn set_craft_density(theme: Option<&ThemeDefinition>, ctx: &egui::Context, density: Density) {
    let font_size = current_body_font_size(ctx);
    let scheme = active_craft_scheme(ctx);
    let brightness = active_craft_brightness(ctx);
    apply_craft_appearance(theme, ctx, scheme, brightness, density, font_size);
}

/// Store `scheme` and `Some(brightness)` in `ctx` and immediately apply the resolved Craft palette
/// via [`resolve_tokens_with_density`] + [`apply_tokens_to_ctx`].
pub fn set_craft_brightness(
    ctx: &egui::Context,
    scheme: Scheme,
    brightness: Brightness,
    font_size: f32,
) {
    let density = active_craft_density(ctx);
    ctx.data_mut(|d| {
        d.insert_temp(craft_scheme_storage_id(), scheme);
        d.insert_temp(craft_brightness_storage_id(), Some(brightness));
        d.insert_temp(craft_density_storage_id(), density);
    });
    let tokens = resolve_tokens_with_density(scheme, brightness, density);
    apply_tokens_to_ctx(ctx, &tokens, font_size);
}

/// Commit Craft `scheme`, optional `brightness` override, and `density` to `ctx`, falling back to
/// `theme` (or updating the active token geometry when `theme` is `None`) when `brightness` is `None`.
pub fn apply_craft_appearance(
    theme: Option<&ThemeDefinition>,
    ctx: &egui::Context,
    scheme: Scheme,
    brightness: Option<Brightness>,
    density: Density,
    font_size: f32,
) {
    ctx.data_mut(|d| {
        d.insert_temp(craft_scheme_storage_id(), scheme);
        d.insert_temp(craft_brightness_storage_id(), brightness);
        d.insert_temp(craft_density_storage_id(), density);
    });
    if let Some(tone) = brightness {
        let tokens = resolve_tokens_with_density(scheme, tone, density);
        apply_tokens_to_ctx(ctx, &tokens, font_size);
    } else if let Some(theme_def) = theme {
        let tokens = tokens_from_theme_with_scheme(theme_def, scheme).with_density(density);
        apply_tokens_to_ctx(ctx, &tokens, font_size);
    } else {
        let mut tokens = tokens_from_ctx(ctx);
        tokens.scheme = scheme;
        tokens.shape = ShapeTokens::for_scheme(scheme);
        tokens.density = density;
        tokens.size = SizeTokens::for_density(density);
        apply_tokens_to_ctx(ctx, &tokens, font_size);
    }
}

fn current_body_font_size(ctx: &egui::Context) -> f32 {
    ctx.style_of(ctx.theme())
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or_else(|| tokens_from_ctx(ctx).typography.body, |f| f.size)
}

/// Synthesize Craft [`Tokens`] from a LuRaCs [`ThemeDefinition`] using an explicit [`Scheme`].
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

/// Synthesize Craft [`Tokens`] from a LuRaCs [`ThemeDefinition`] (defaults to [`Scheme::Flat`]).
#[must_use]
pub fn tokens_from_theme(theme: &ThemeDefinition) -> Tokens {
    tokens_from_theme_with_scheme(theme, Scheme::Flat)
}

/// Convert a [`ThemeDefinition`] into crisp Craft `egui::Visuals`.
#[must_use]
pub fn build_visuals(theme: &ThemeDefinition) -> egui::Visuals {
    luracs_ui_theme::build_visuals(&tokens_from_theme(theme))
}

/// Apply a [`ThemeDefinition`]'s Craft tokens and visuals to `ctx` (pinning both Dark & Light slots),
/// preserving the current body font size.
pub fn apply_theme_to_ctx(theme: &ThemeDefinition, ctx: &egui::Context) {
    let font_size = current_body_font_size(ctx);
    apply_theme_to_ctx_with_font_size(theme, ctx, font_size);
}

/// Apply a [`ThemeDefinition`]'s Craft tokens and visuals to `ctx` at an explicit `font_size`,
/// respecting the active Craft [`Scheme`], [`Brightness`] override, and [`Density`] stored in `ctx`.
pub fn apply_theme_to_ctx_with_font_size(
    theme: &ThemeDefinition,
    ctx: &egui::Context,
    font_size: f32,
) {
    let scheme = active_craft_scheme(ctx);
    let density = active_craft_density(ctx);
    let tokens = active_craft_brightness(ctx).map_or_else(
        || tokens_from_theme_with_scheme(theme, scheme).with_density(density),
        |brightness| resolve_tokens_with_density(scheme, brightness, density),
    );
    apply_tokens_to_ctx(ctx, &tokens, font_size);
}

/// Switch `theme_manager` to `name` and apply its visuals to `ctx`.
pub fn apply_theme_by_name(
    theme_manager: &mut ThemeManager,
    ctx: &egui::Context,
    name: &str,
) -> ThemeResult<()> {
    theme_manager.set_theme_by_name(name)?;
    apply_theme_to_ctx(theme_manager.current(), ctx);
    Ok(())
}

/// Refresh `theme_manager`'s current theme from the registry and apply its visuals to `ctx`.
pub fn apply_current_theme(
    theme_manager: &mut ThemeManager,
    ctx: &egui::Context,
) -> ThemeResult<()> {
    theme_manager.refresh_current()?;
    apply_theme_to_ctx(theme_manager.current(), ctx);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_core::theme::{catppuccin_latte, catppuccin_mocha, names};

    #[test]
    fn color_and_stroke_roundtrip_between_domain_and_egui() {
        let opaque = Color::from_rgb(12, 34, 56);
        assert_eq!(opaque.to_egui().to_domain(), opaque);

        // Translucent colors undergo 8-bit premultiply/unpremultiply in egui::Color32,
        // so each RGB channel stays within 1 step of the original (not darkened by a/255).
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
    fn build_visuals_reflects_dark_and_light_theme_variants() {
        let dark = catppuccin_mocha();
        let dark_v = build_visuals(&dark);
        assert!(dark_v.dark_mode);
        assert_eq!(dark_v.panel_fill, dark.colors.background.to_egui());
        assert_eq!(dark_v.override_text_color, Some(dark.colors.text.to_egui()));
        assert_eq!(dark_v.error_fg_color, dark.colors.error.to_egui());

        let light = catppuccin_latte();
        let light_v = build_visuals(&light);
        assert!(!light_v.dark_mode);
        assert_eq!(light_v.panel_fill, light.colors.background.to_egui());
    }

    #[test]
    fn apply_theme_by_name_updates_context_and_rejects_unknown_theme() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_theme_egui_{}", std::process::id()));
        let mut mgr = ThemeManager::new(&dir, &dir, Some(names::CATPPUCCIN_MOCHA));
        let ctx = egui::Context::default();

        apply_theme_by_name(&mut mgr, &ctx, names::LIGHT).unwrap();
        assert_eq!(mgr.current_name(), names::LIGHT);

        assert!(apply_theme_by_name(&mut mgr, &ctx, "nonexistent-theme").is_err());
    }

    #[test]
    fn apply_theme_to_ctx_populates_craft_tokens_zero_shadow_and_thin_scrollbars() {
        let dark = catppuccin_mocha();
        let ctx = egui::Context::default();
        apply_theme_to_ctx_with_font_size(&dark, &ctx, 14.0);

        let tokens = tokens_from_ctx(&ctx);
        assert!(tokens.dark_mode);
        assert_eq!(tokens.colors.surface.panel, dark.colors.background.to_egui());
        assert_eq!(tokens.colors.accent.accent, dark.colors.accent.to_egui());
        assert_eq!(tokens.typography.body, 14.0);

        let style = ctx.style_of(egui::Theme::Dark);
        assert_eq!(style.visuals.window_shadow, egui::epaint::Shadow::NONE);
        assert_eq!(style.visuals.popup_shadow, egui::epaint::Shadow::NONE);
        assert_eq!(style.spacing.scroll.bar_width, 6.0);
    }

    #[test]
    fn craft_scheme_toggles_between_flat_and_quiet_live() {
        let dark = catppuccin_mocha();
        let ctx = egui::Context::default();
        assert_eq!(active_craft_scheme(&ctx), Scheme::Flat);

        apply_theme_to_ctx_with_font_size(&dark, &ctx, 14.0);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Flat);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 4.0);
        assert_eq!(tokens_from_ctx(&ctx).shape.floating_radius, 8.0);

        set_craft_scheme(Some(&dark), &ctx, Scheme::Quiet);
        assert_eq!(active_craft_scheme(&ctx), Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 8.0);
        assert_eq!(tokens_from_ctx(&ctx).shape.floating_radius, 14.0);

        // Switching theme preserves the selected Quiet scheme.
        let light = catppuccin_latte();
        apply_theme_to_ctx(&light, &ctx);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 8.0);

        // Brightness override applies resolved Craft palette and persists across scheme changes.
        assert_eq!(active_craft_brightness(&ctx), None);
        set_craft_brightness(&ctx, Scheme::Quiet, Brightness::Light, 14.0);
        assert_eq!(active_craft_brightness(&ctx), Some(Brightness::Light));
        assert_eq!(tokens_from_ctx(&ctx).brightness, Brightness::Light);
        assert!(!tokens_from_ctx(&ctx).dark_mode);

        // Even with theme=None, set_craft_scheme stores the scheme in ctx.
        set_craft_scheme(None, &ctx, Scheme::Flat);
        assert_eq!(active_craft_scheme(&ctx), Scheme::Flat);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Flat);
        assert_eq!(tokens_from_ctx(&ctx).brightness, Brightness::Light);
    }

    #[test]
    fn craft_scheme_and_brightness_parse_format_and_startup_restore() {
        for scheme in Scheme::ALL {
            assert_eq!(parse_craft_scheme(Some(format_craft_scheme(scheme))), scheme);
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

        // Startup restoration: Quiet + MediumDark
        let dark_def = catppuccin_mocha();
        let ctx_dark = egui::Context::default();
        let theme_cfg_dark = luracs_core::settings::Theme {
            craft_scheme: Some("quiet".into()),
            craft_brightness: Some("medium_dark".into()),
            font_size: 13,
            ..Default::default()
        };
        apply_startup_theme(&dark_def, &theme_cfg_dark, &ctx_dark);
        assert_eq!(active_craft_scheme(&ctx_dark), Scheme::Quiet);
        assert_eq!(
            active_craft_brightness(&ctx_dark),
            Some(Brightness::MediumDark)
        );
        let tokens_dark = tokens_from_ctx(&ctx_dark);
        assert_eq!(tokens_dark.scheme, Scheme::Quiet);
        assert_eq!(tokens_dark.brightness, Brightness::MediumDark);
        assert!(tokens_dark.dark_mode);

        // Startup restoration: Quiet + MediumLight
        let ctx_light = egui::Context::default();
        let theme_cfg_light = luracs_core::settings::Theme {
            craft_scheme: Some("quiet".into()),
            craft_brightness: Some("medium_light".into()),
            font_size: 14,
            ..Default::default()
        };
        apply_startup_theme(&dark_def, &theme_cfg_light, &ctx_light);
        assert_eq!(active_craft_scheme(&ctx_light), Scheme::Quiet);
        assert_eq!(
            active_craft_brightness(&ctx_light),
            Some(Brightness::MediumLight)
        );
        let tokens_light = tokens_from_ctx(&ctx_light);
        assert_eq!(tokens_light.scheme, Scheme::Quiet);
        assert_eq!(tokens_light.brightness, Brightness::MediumLight);
        assert!(!tokens_light.dark_mode);

        // Density parse/format + startup restoration.
        for density in Density::ALL {
            assert_eq!(
                parse_craft_density(Some(format_craft_density(density))),
                density
            );
        }
        assert_eq!(parse_craft_density(None), Density::Comfortable);
        assert_eq!(parse_craft_density(Some("unknown")), Density::Comfortable);

        let ctx_compact = egui::Context::default();
        let theme_cfg_compact = luracs_core::settings::Theme {
            craft_scheme: Some("flat".into()),
            craft_density: Some("compact".into()),
            font_size: 13,
            ..Default::default()
        };
        apply_startup_theme(&dark_def, &theme_cfg_compact, &ctx_compact);
        assert_eq!(active_craft_density(&ctx_compact), Density::Compact);
        assert_eq!(tokens_from_ctx(&ctx_compact).density, Density::Compact);
        assert_eq!(tokens_from_ctx(&ctx_compact).size.rail_width, 36.0);

        set_craft_density(Some(&dark_def), &ctx_compact, Density::Comfortable);
        assert_eq!(active_craft_density(&ctx_compact), Density::Comfortable);
        assert_eq!(tokens_from_ctx(&ctx_compact).size.rail_width, 40.0);
    }
}
