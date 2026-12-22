//! 3-pane derivative / SNR diagnostic view for automated peak search.

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split};
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt as _;
use luracs_egui_kit::{VLine, add_vline, apply_default_y_margins};
use luracs_numerics::PeakSearchDiagnostics;
use rsplot::{Plot1D, YAxis};

use super::usize_to_f64;

/// State for the 3-pane peak-search derivative/SNR diagnostic panel.
pub struct DebugViewState {
    d1_plot: Option<Plot1D>,
    d2_plot: Option<Plot1D>,
    pub(super) diagnostics: Option<PeakSearchDiagnostics>,
    #[cfg(test)]
    pub(super) last_plot_rects: [egui::Rect; 3],
    pub(super) peaks: Option<Vec<(usize, usize, usize)>>,
    spectrum_plot: Option<Plot1D>,
    pub(super) spectrum_y: Option<Vec<f64>>,
}

impl std::fmt::Debug for DebugViewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DebugViewState")
            .field("has_diagnostics", &self.diagnostics.is_some())
            .field("peaks", &self.peaks)
            .finish_non_exhaustive()
    }
}

impl DebugViewState {
    /// Plot titles for the primary and secondary diagnostic panes.
    pub(super) const fn curve_labels(&self) -> (&'static str, &'static str) {
        if let Some(diag) = &self.diagnostics
            && diag.is_multiscale()
        {
            ("Adaptive Continuum", "Multi-Scale Peak SNR")
        } else {
            ("First Derivative", "Second Derivative")
        }
    }

    pub(super) fn new(render_state: Option<&RenderState>) -> Self {
        let make_plot = |rs: &RenderState, id: u64| {
            let mut plot = Plot1D::new(rs, id);
            apply_default_y_margins(&mut plot);
            plot
        };
        Self {
            d1_plot: render_state.map(|rs| make_plot(rs, 0x1002)),
            d2_plot: render_state.map(|rs| make_plot(rs, 0x1003)),
            diagnostics: None,
            #[cfg(test)]
            last_plot_rects: [egui::Rect::NOTHING; 3],
            peaks: None,
            spectrum_plot: render_state.map(|rs| make_plot(rs, 0x1001)),
            spectrum_y: None,
        }
    }

    pub(super) fn render(&mut self, ui: &mut egui::Ui) {
        let (d1_label, d2_label) = self.curve_labels();
        let (d1_trace, d2_trace) = self.diagnostics.as_ref().map_or((None, None), |diag| {
            let (first, second) = diag.traces();
            (Some(first), Some(second))
        });
        let spectrum_y = self.spectrum_y.as_deref();
        let peaks = self.peaks.as_deref();
        let spectrum_plot = &mut self.spectrum_plot;
        let d1_plot = &mut self.d1_plot;
        let d2_plot = &mut self.d2_plot;

        #[cfg(test)]
        let mut rect0 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut rect1 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut rect2 = egui::Rect::NOTHING;

        Split::vertical("spectrum_derivatives_split")
            .resizable(true)
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect0 = pane_ui.max_rect();
                }
                pane_ui.label("Spectrum");
                if let Some(plot) = spectrum_plot {
                    render_one_plot(plot, spectrum_y, peaks, pane_ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect1 = pane_ui.max_rect();
                }
                pane_ui.label(d1_label);
                if let Some(plot) = d1_plot {
                    render_one_plot(plot, d1_trace, peaks, pane_ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect2 = pane_ui.max_rect();
                }
                pane_ui.label(d2_label);
                if let Some(plot) = d2_plot {
                    render_one_plot(plot, d2_trace, peaks, pane_ui);
                }
            })
            .show(ui);

        #[cfg(test)]
        {
            self.last_plot_rects = [rect0, rect1, rect2];
        }
    }

    pub(super) fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.spectrum_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.d1_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.d2_plot {
            colors.apply_to(plot);
        }
    }
}

fn render_one_plot(
    plot: &mut Plot1D,
    y_data: Option<&[f64]>,
    peaks: Option<&[(usize, usize, usize)]>,
    ui: &mut egui::Ui,
) {
    plot.clear();
    plot.set_graph_y_label("", YAxis::Left);
    plot.set_x_min_pos(Some(0.0_f64));

    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    if let Some(y_vals) = y_data {
        let x_vals: Vec<f64> = (0..y_vals.len()).map(usize_to_f64).collect();
        plot.add_curve(&x_vals, y_vals, tokens.colors.text.primary);
    }
    if let Some(peak_list) = peaks {
        let (left_col, center_col, right_col) = if tokens.dark_mode {
            (Color32::RED, Color32::LIGHT_BLUE, Color32::GREEN)
        } else {
            (
                tokens.colors.status.error,
                tokens.colors.accent.accent,
                tokens.colors.status.success,
            )
        };
        for &(left_ch, center_ch, right_ch) in peak_list {
            for (x_pos, color) in [
                (usize_to_f64(left_ch), left_col),
                (usize_to_f64(center_ch), center_col),
                (usize_to_f64(right_ch), right_col),
            ] {
                add_vline(plot, VLine::solid(x_pos, color, 1.5));
            }
        }
    }
    plot.show(ui);
}
