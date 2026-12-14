//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}` and `luracs_core::theme`.

use eframe::egui;
use luracs_core::theme::{ResolvedPlotColors, ThemeDefinition, ThemeManager, ThemeResult, Variant};
use luracs_domain::{Color, Stroke};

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

/// Convert a [`ThemeDefinition`] into an `egui::Visuals`.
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

/// Apply a [`ThemeDefinition`]'s visuals to `ctx` (pinning both Dark & Light slots).
pub fn apply_theme_to_ctx(theme: &ThemeDefinition, ctx: &egui::Context) {
    let visuals = build_visuals(theme);
    let egui_theme = match theme.meta.variant {
        Variant::Dark => egui::Theme::Dark,
        Variant::Light => egui::Theme::Light,
    };
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.set_theme(match egui_theme {
        egui::Theme::Dark => egui::ThemePreference::Dark,
        egui::Theme::Light => egui::ThemePreference::Light,
    });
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

/// Build an [`egui_dock::Style`] synchronized with the active `egui` theme and font scale.
#[must_use]
pub fn dock_style_from_theme(ui: &egui::Ui) -> egui_dock::Style {
    let mut style = egui_dock::Style::from_egui(ui.style());
    let visuals = ui.visuals();

    let bg = visuals.panel_fill;
    let surface = visuals.faint_bg_color;
    let hovered_bg = visuals.widgets.hovered.bg_fill;
    let border = visuals.widgets.noninteractive.bg_stroke.color;
    let accent = visuals.selection.stroke.color;
    let active_fill = visuals.widgets.active.bg_fill;
    let text = visuals.text_color();

    style.main_surface_border_stroke = egui::Stroke::new(1.0, border);

    style.tab_bar.bg_fill = surface;
    style.tab_bar.hline_color = border;
    style.tab_bar.height = ui.text_style_height(&egui::TextStyle::Button).max(16.0) + 10.0;

    style.tab.tab_body.bg_fill = bg;
    style.tab.tab_body.stroke = egui::Stroke::new(1.0, border);
    style.tab.tab_body.inner_margin = egui::Margin::same(4);

    style.tab.active.bg_fill = bg;
    style.tab.active.text_color = text;
    style.tab.active.outline_color = border;

    style.tab.focused.bg_fill = bg;
    style.tab.focused.text_color = text;
    style.tab.focused.outline_color = accent;

    style.tab.inactive.bg_fill = surface;
    style.tab.inactive.outline_color = border;

    style.tab.hovered.bg_fill = hovered_bg;
    style.tab.hovered.text_color = text;
    style.tab.hovered.outline_color = accent;

    style.separator.color_idle = border;
    style.separator.color_hovered = accent;
    style.separator.color_dragged = active_fill;

    style.overlay.selection_color = visuals.selection.bg_fill;

    style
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
    fn dock_style_from_theme_matches_active_visuals() {
        let dark = catppuccin_mocha();
        let ctx = egui::Context::default();
        apply_theme_to_ctx(&dark, &ctx);

        let mut captured_style = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            captured_style = Some(dock_style_from_theme(ui));
        });
        output.textures_delta.clear();
        let style = captured_style.expect("dock_style_from_theme captured");
        assert_eq!(style.tab.tab_body.bg_fill, dark.colors.background.to_egui());
        assert_eq!(style.tab_bar.bg_fill, dark.colors.surface.to_egui());
        assert_eq!(
            style.tab.focused.outline_color,
            dark.colors.accent.to_egui()
        );
        assert!(style.tab_bar.height >= 26.0);
    }
}
