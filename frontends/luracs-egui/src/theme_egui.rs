//! `egui` / `rsplot` adapters for `luracs_domain::{Color, Stroke}` and `luracs_core::theme`.

use eframe::egui;
use luracs_core::theme::{
    ResolvedPlotColors, ThemeDefinition, ThemeManager, ThemeResult, Variant,
};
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
        Color::from_rgba_unmultiplied(self.r(), self.g(), self.b(), self.a())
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
