//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}`, `luracs_core::theme`,
//! and [`craft_theme::Resolved`].

use craft_theme::{Appearance, Contrast, Mode, Resolved, Rgba, TextSize};
use eframe::egui;
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, Variant};
use luracs_domain::{Color, Stroke};
use luracs_ui_kit::theme::{
    Brightness, CustomColors, Density, Scheme, Tokens, apply_resolved_to_ctx, apply_tokens_to_ctx,
    build_visuals, resolve_craft_theme, resolve_tokens_with_density, rgba_to_color32,
    tokens_from_custom_colors,
};

/// Canonical Craft appearance configuration derived from `luracs_core::settings::Theme`.
///
/// # Examples
///
/// ```
/// use eframe::egui;
/// use luracs_core::theme::catppuccin_mocha;
/// use luracs_egui::theme_egui::{CraftAppearance, apply_appearance};
/// use luracs_ui_kit::theme::{Density, Scheme, tokens_from_ctx};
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
        let resolved = resolve_craft_theme(appearance.scheme, tone, appearance.density);
        let tokens = resolve_tokens_with_density(appearance.scheme, tone, appearance.density);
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
    let resolved = craft_theme::resolve(&theme_def.to_craft_theme(), craft_appearance, None);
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
    use luracs_ui_kit::theme::tokens_from_ctx;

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
        let dark_v =
            luracs_ui_kit::theme::build_visuals(&tokens_from_theme_with_scheme(&dark, Scheme::Flat));
        assert!(dark_v.dark_mode);
        assert_eq!(dark_v.panel_fill, dark.colors.background.to_egui());
        assert_eq!(dark_v.override_text_color, Some(dark.colors.text.to_egui()));
        assert_eq!(dark_v.error_fg_color, dark.colors.error.to_egui());

        let light = catppuccin_latte();
        let light_v =
            luracs_ui_kit::theme::build_visuals(&tokens_from_theme_with_scheme(&light, Scheme::Flat));
        assert!(!light_v.dark_mode);
        assert_eq!(light_v.panel_fill, light.colors.background.to_egui());
    }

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

        // Roundtrip write_to_theme_settings <-> from_theme_settings.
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

        // Startup restoration: Quiet + MediumDark + Compact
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

        // Startup restoration: Quiet + MediumLight + Comfortable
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
        assert_eq!(visuals.panel_fill, resolved.tokens.color.surface.panel.to_egui());

        let ctx = egui::Context::default();
        apply_resolved(&ctx, &resolved, appearance, 15.0);
        assert_eq!(luracs_ui_kit::theme::resolved_from_ctx(&ctx), Some(resolved));
        assert_eq!(tokens_from_ctx(&ctx).typography.body, 15.0);

        // Verify `craft-theme-store` in-memory client initializes cleanly.
        let client = craft_theme_store::SuiteClient::memory();
        assert!(client.shown().is_empty());
    }
}
