//! Photofraction and ROI-peak normalization Gamma Tool panel.
//!
//! Normalizes visible spectra to a selected photopeak ROI so Compton continuum
//! levels and photofractions (`ROI counts / total spectrum counts`) can be
//! compared directly across spectra.

use craft_theme::{
    TypeRole, Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::{Divider, Shade, Text};
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use eframe::egui;
use luracs_core::{RoiManager, SpectrumManager};
use luracs_domain::CountField;
use luracs_egui_kit::chrome::render_footer_bar;
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::spectrum_plot::{
    SpectrumPlotState, norm_roi_options, set_norm_roi, sync_norm_roi,
};
use luracs_egui_kit::widgets::CraftSelect;

/// Dockable Gamma Tool panel for ROI-peak normalization and photofraction comparison.
#[derive(Default)]
pub struct PhotofractionWindow;

impl PhotofractionWindow {
    /// Creates a new Photofraction tool panel.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Renders the Photofraction panel contents.
    ///
    /// Returns `true` when the user clicks Close.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        plot_state: &mut SpectrumPlotState,
        spectrum_manager: &SpectrumManager,
        roi_manager: &RoiManager,
    ) -> bool {
        let mut close_requested = false;
        let metrics = UiMetrics::from_ui(ui);

        Text::new("Photofraction")
            .role(TypeRole::Heading)
            .show(ui);
        Text::new(
            "Normalize visible spectra to a photopeak ROI to compare photofraction and Compton continuum levels.",
        )
        .shade(Shade::Muted)
        .show(ui);
        ui.add_space(6.0);

        sync_norm_roi(plot_state, roi_manager);
        let norm_options = norm_roi_options(plot_state.owned_spectrum.as_deref(), roi_manager);
        let mut new_norm = plot_state.norm_roi.clone();

        ui.horizontal_wrapped(|ui| {
            Text::new("Normalize to ROI:").shade(Shade::Muted).show(ui);
            CraftSelect::pairs(
                "photofraction_norm_roi",
                &mut new_norm,
                norm_options.iter().map(|(k, l)| (k.clone(), l.as_str())),
            )
            .a11y_label("Normalize spectrum to ROI peak height")
            .width(metrics.clamp_em(14.0, 140.0, 240.0))
            .show(ui);

            if plot_state.norm_roi.is_some()
                && Button::new("Reset")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
            {
                new_norm = None;
            }
        });

        if new_norm != plot_state.norm_roi {
            set_norm_roi(plot_state, spectrum_manager, roi_manager, new_norm);
        }

        ui.add_space(6.0);
        Divider::horizontal().show(ui);
        ui.add_space(6.0);

        if let Some(tag) = plot_state.norm_roi.as_deref() {
            let rows = collect_photofraction_rows(
                spectrum_manager,
                tag,
                plot_state.owned_spectrum.as_deref(),
            );
            if rows.is_empty() {
                Notice::new(
                    Tone::Neutral,
                    "No visible spectra contain counts for the selected ROI.",
                )
                .layout(NoticeLayout::Centred)
                .title("No matching spectra")
                .sizing(Sizing::FillWidth)
                .show(ui);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("photofraction_summary_scroll")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("photofraction_summary_grid")
                            .num_columns(5)
                            .striped(true)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                for header in [
                                    "Spectrum",
                                    "ROI Counts",
                                    "Total Counts",
                                    "Photofraction",
                                    "Source",
                                ] {
                                    Text::new(header).shade(Shade::Muted).show(ui);
                                }
                                ui.end_row();

                                for row in &rows {
                                    ui.label(&row.spectrum);
                                    ui.label(format!("{:.0}", row.roi_counts));
                                    ui.label(format!("{:.0}", row.total_counts));
                                    let pf = row.photofraction_pct().map_or_else(
                                        || "—".to_owned(),
                                        |pct| format!("{pct:.2}%"),
                                    );
                                    ui.label(pf);
                                    Text::new(if row.is_net { "Net (fit)" } else { "Gross" })
                                        .shade(Shade::Muted)
                                        .show(ui);
                                    ui.end_row();
                                }
                            });
                    });
            }
        } else {
            Notice::new(
                Tone::Neutral,
                "Choose a photopeak ROI above to normalize spectra to peak height 1.0 and view photofraction metrics.",
            )
            .layout(NoticeLayout::Centred)
            .title("Normalization inactive")
            .sizing(Sizing::FillWidth)
            .show(ui);
        }

        ui.add_space(8.0);
        render_footer_bar(
            ui,
            |_| {},
            |ui| {
                if Button::new("Close")
                    .variant(Variant::look(Emphasis::Outline, Tone::Neutral))
                    .show(ui)
                    .clicked()
                {
                    close_requested = true;
                }
            },
        );

        close_requested
    }
}

#[derive(Debug, Clone)]
struct PhotofractionRow {
    spectrum: String,
    roi_counts: f64,
    total_counts: f64,
    is_net: bool,
}

impl PhotofractionRow {
    fn photofraction_pct(&self) -> Option<f64> {
        if self.total_counts > 0.0 && self.roi_counts.is_finite() && self.total_counts.is_finite() {
            Some(100.0 * self.roi_counts / self.total_counts)
        } else {
            None
        }
    }
}

fn collect_photofraction_rows(
    spectrum_manager: &SpectrumManager,
    roi_tag: &str,
    owned_spectrum: Option<&str>,
) -> Vec<PhotofractionRow> {
    let mut names: Vec<&String> = spectrum_manager
        .spectrum_registry
        .iter()
        .filter(|(name, spec)| {
            owned_spectrum.map_or(spec.show_in_plot, |owner| name.as_str() == owner)
        })
        .map(|(name, _)| name)
        .collect();
    names.sort();

    let mut rows = Vec::new();
    for name in names {
        let Some(spec) = spectrum_manager.spectrum_registry.get(name) else {
            continue;
        };
        let Some(roi) = spec.rois.get(roi_tag) else {
            continue;
        };
        let total_counts: f64 = spec
            .foreground
            .as_ref()
            .map_or(0.0, |fg| fg.y_axis.iter().copied().sum());
        let (roi_counts, is_net) = roi
            .get_count_data(CountField::N, false)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or((roi.roi_counts, false), |net| (net, true));
        rows.push(PhotofractionRow {
            spectrum: name.clone(),
            roi_counts,
            total_counts,
            is_net,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photofraction_pct_computes_ratio_and_handles_zero_total() {
        let row = PhotofractionRow {
            spectrum: "Cs137".to_owned(),
            roi_counts: 250.0,
            total_counts: 1000.0,
            is_net: true,
        };
        let pct = row.photofraction_pct().expect("non-zero total");
        assert!((pct - 25.0).abs() < 1e-9);

        let empty = PhotofractionRow {
            spectrum: "Empty".to_owned(),
            roi_counts: 0.0,
            total_counts: 0.0,
            is_net: false,
        };
        assert_eq!(empty.photofraction_pct(), None);
    }
}
