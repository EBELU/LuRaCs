//! `egui` and `rsplot` adapters for `luracs_domain::{Color, Stroke}` and `luracs_core::theme`.

use eframe::egui;
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, ThemeManager, ThemeResult, Variant};
use luracs_domain::{Color, Stroke};

/// Converts a domain [`Color`] into an `egui::Color32`.
pub trait ToEguiColor {
    /// Converts `self` from unmultiplied sRGBA into an `egui::Color32`.
    fn to_egui(self) -> egui::Color32;
}

impl ToEguiColor for Color {
    fn to_egui(self) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r, self.g, self.b, self.a)
    }
}

/// Converts an `egui::Color32` back into a domain [`Color`].
pub trait FromEguiColor {
    /// Converts `self` into an unmultiplied sRGBA domain [`Color`].
    fn to_domain(self) -> Color;
}

impl FromEguiColor for egui::Color32 {
    fn to_domain(self) -> Color {
        let [r, g, b, a] = self.to_srgba_unmultiplied();
        Color::from_rgba_unmultiplied(r, g, b, a)
    }
}

/// Converts a domain [`Stroke`] into an `egui::Stroke`.
pub trait ToEguiStroke {
    /// Converts `self` into an `egui::Stroke` preserving width and color.
    fn to_egui(self) -> egui::Stroke;
}

impl ToEguiStroke for Stroke {
    fn to_egui(self) -> egui::Stroke {
        egui::Stroke::new(self.width, self.color.to_egui())
    }
}

/// Extension methods for applying [`ResolvedPlotColors`] to `rsplot` widgets.
pub trait ResolvedPlotColorsExt {
    /// Applies this palette to a retained `rsplot::Plot1D` widget.
    fn apply_to(&self, plot: &mut rsplot::Plot1D);
}

impl ResolvedPlotColorsExt for ResolvedPlotColors {
    fn apply_to(&self, plot: &mut rsplot::Plot1D) {
        apply_plot_colors(self, plot);
    }
}

/// Extension methods for applying [`ThemeManager`] themes directly to `egui`.
pub trait ThemeManagerExt {
    /// Switches the active theme to `name` and applies its visuals to `ui`'s context.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not found in the theme registry or fails to load.
    fn apply(&mut self, ui: &egui::Ui, name: &str) -> ThemeResult<()>;

    /// Refreshes the active theme from the registry and applies its visuals to `ctx`.
    ///
    /// # Errors
    ///
    /// Returns an error if reloading the active theme from the registry fails.
    fn apply_current(&mut self, ctx: &egui::Context) -> ThemeResult<()>;

    /// Applies the currently loaded theme's visuals to `ctx` without reloading from disk.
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

/// Applies a [`ResolvedPlotColors`] palette to a retained `rsplot::Plot1D` widget.
pub fn apply_plot_colors(colors: &ResolvedPlotColors, plot: &mut rsplot::Plot1D) {
    // NOTE: Opaque grid colors from themes would overpower plotted spectra, so derive a
    // subtle translucent grid (alpha 28/255) from the axis color unless already translucent.
    let grid = if colors.grid.a == 255 {
        egui::Color32::from_rgba_unmultiplied(colors.axis.r, colors.axis.g, colors.axis.b, 28)
    } else {
        colors.grid.to_egui()
    };
    plot.set_foreground_colors(colors.axis.to_egui(), grid);
    plot.set_background_colors(colors.background.to_egui(), colors.background.to_egui());
}

/// Converts a [`ThemeDefinition`] into an `egui::Visuals`.
///
/// # Examples
///
/// ```
/// use luracs_core::theme::catppuccin_mocha;
/// use luracs_egui::theme_egui::build_visuals;
///
/// let visuals = build_visuals(&catppuccin_mocha());
/// assert!(visuals.dark_mode);
/// ```
pub fn build_visuals(theme: &ThemeDefinition) -> egui::Visuals {
    use egui::Stroke as EguiStroke;

    let c = &theme.colors;
    let mut v = egui::Visuals {
        dark_mode: matches!(theme.meta.variant, Variant::Dark),
        ..if matches!(theme.meta.variant, Variant::Dark) {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        }
    };

    let bg = c.background.to_egui();
    let surface = c.surface.to_egui();
    let surface_raised = c.surface_raised.to_egui();
    let text = c.text.to_egui();
    let accent = c.accent.to_egui();
    let accent_hover = c.accent_hover.to_egui();
    let border = c.border.to_egui();

    v.panel_fill = bg;
    v.window_fill = bg;
    v.faint_bg_color = surface;
    v.extreme_bg_color = surface;
    v.window_stroke = EguiStroke::new(1.0, border);
    v.window_shadow = egui::epaint::Shadow::NONE;

    // NOTE: Force uniform text color so egui's built-in dark/light fallbacks cannot clash
    // with custom theme surfaces.
    v.override_text_color = Some(text);

    v.widgets.noninteractive.bg_fill = bg;
    v.widgets.noninteractive.bg_stroke = EguiStroke::new(1.0, border);
    v.widgets.noninteractive.fg_stroke = EguiStroke::new(1.0, text);

    v.widgets.inactive.bg_fill = surface;
    v.widgets.inactive.weak_bg_fill = surface;
    v.widgets.inactive.bg_stroke = EguiStroke::new(1.0, border);
    v.widgets.inactive.fg_stroke = EguiStroke::new(1.0, text);

    v.widgets.hovered.bg_fill = surface_raised;
    v.widgets.hovered.weak_bg_fill = surface_raised;
    v.widgets.hovered.bg_stroke = EguiStroke::new(1.0, accent);
    v.widgets.hovered.fg_stroke = EguiStroke::new(1.0, text);

    v.widgets.active.bg_fill = accent;
    v.widgets.active.weak_bg_fill = accent;
    v.widgets.active.bg_stroke = EguiStroke::new(1.0, accent_hover);
    v.widgets.active.fg_stroke = EguiStroke::new(1.0, text);

    v.widgets.open.bg_fill = surface_raised;
    v.widgets.open.weak_bg_fill = surface_raised;

    v.selection.bg_fill = accent.linear_multiply(0.35);
    v.selection.stroke = EguiStroke::new(1.0, accent);

    v.hyperlink_color = accent;
    v.warn_fg_color = c.warning.to_egui();
    v.error_fg_color = c.error.to_egui();

    v
}

/// Applies a [`ThemeDefinition`]'s visuals to `ctx`, pinning both dark and light slots.
pub fn apply_theme_to_ctx(theme: &ThemeDefinition, ctx: &egui::Context) {
    let visuals = build_visuals(theme);
    let egui_theme = match theme.meta.variant {
        Variant::Dark => egui::Theme::Dark,
        Variant::Light => egui::Theme::Light,
    };
    // NOTE: Pin both Dark and Light slots so OS theme-change events cannot silently revert
    // egui to its built-in default palette behind `ThemeManager`.
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.set_theme(match egui_theme {
        egui::Theme::Dark => egui::ThemePreference::Dark,
        egui::Theme::Light => egui::ThemePreference::Light,
    });
}

/// Switches `theme_manager` to `name` and applies its visuals to `ctx`.
///
/// # Errors
///
/// Returns an error if `name` is not registered or cannot be loaded by `theme_manager`.
pub fn apply_theme_by_name(
    theme_manager: &mut ThemeManager,
    ctx: &egui::Context,
    name: &str,
) -> ThemeResult<()> {
    theme_manager.set_theme_by_name(name)?;
    apply_theme_to_ctx(theme_manager.current(), ctx);
    Ok(())
}

/// Refreshes `theme_manager`'s active theme from the registry and applies its visuals to `ctx`.
///
/// # Errors
///
/// Returns an error if reloading the active theme from the registry fails.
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
}
