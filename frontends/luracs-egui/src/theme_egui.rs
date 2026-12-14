//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}` and `luracs_core::theme`.

use eframe::egui;
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, ThemeManager, ThemeResult, Variant};
use luracs_domain::{Color, Stroke};
use luracs_ui_theme::{
    CustomColors, Scheme, Tokens, apply_tokens_to_ctx, tokens_from_ctx, tokens_from_custom_colors,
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

/// Return the currently selected Craft surface [`Scheme`] for `ctx` (defaults to [`Scheme::Flat`]).
#[must_use]
pub fn active_craft_scheme(ctx: &egui::Context) -> Scheme {
    ctx.data(|d| d.get_temp::<Scheme>(craft_scheme_storage_id()))
        .unwrap_or(Scheme::Flat)
}

/// Store `scheme` in `ctx` and immediately re-apply `theme` using the new Craft [`Scheme`].
pub fn set_craft_scheme(theme: &ThemeDefinition, ctx: &egui::Context, scheme: Scheme) {
    ctx.data_mut(|d| {
        d.insert_temp(craft_scheme_storage_id(), scheme);
    });
    apply_theme_to_ctx(theme, ctx);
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
    let font_size = ctx
        .style_of(ctx.theme())
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or_else(|| tokens_from_ctx(ctx).typography.body, |f| f.size);
    apply_theme_to_ctx_with_font_size(theme, ctx, font_size);
}

/// Apply a [`ThemeDefinition`]'s Craft tokens and visuals to `ctx` at an explicit `font_size`,
/// respecting the active Craft [`Scheme`] stored in `ctx`.
pub fn apply_theme_to_ctx_with_font_size(
    theme: &ThemeDefinition,
    ctx: &egui::Context,
    font_size: f32,
) {
    let scheme = active_craft_scheme(ctx);
    let tokens = tokens_from_theme_with_scheme(theme, scheme);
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

        set_craft_scheme(&dark, &ctx, Scheme::Quiet);
        assert_eq!(active_craft_scheme(&ctx), Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 8.0);
        assert_eq!(tokens_from_ctx(&ctx).shape.floating_radius, 14.0);

        // Switching theme preserves the selected Quiet scheme.
        let light = catppuccin_latte();
        apply_theme_to_ctx(&light, &ctx);
        assert_eq!(tokens_from_ctx(&ctx).scheme, Scheme::Quiet);
        assert_eq!(tokens_from_ctx(&ctx).shape.control_radius, 8.0);
    }
}
