//! Peak Features calculator panel computing Backscatter, Compton Edge,
//! Photopeak, and 1st/2nd Escape Peak energies and broadcasting vertical
//! reference lines to [`SpectrumScreen`].

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui::{self, Color32};

use crate::gui::SpectrumScreen;
use crate::gui::chrome::render_footer_bar;
use crate::gui::widgets::form_grid::{MISSING_VALUE, form_grid};

const ELECTRON_REST_MASS_KEV: f64 = 511.0;

const PAIR_PRODUCTION_THRESHOLD_KEV: f64 = 1022.0;

/// Single calculated gamma-ray interaction feature row.
#[derive(Debug, Clone)]
pub struct PeakFeatureRow {
    /// Feature display name (e.g., `"Compton Edge"`).
    pub label: &'static str,
    /// Whether this feature's vertical reference line should be shown on plots.
    pub enabled: bool,
    /// Computed feature energy in keV (`None` when below physical threshold, e.g., escape peaks < 1022 keV).
    pub energy_kev: Option<f64>,
    /// Line color used when displaying this feature on spectrum plots.
    pub color: Color32,
}

/// Dockable panel computing gamma-ray peak features from an input photopeak energy.
#[derive(Debug, Clone)]
pub struct PeakFeaturesWindow {
    /// Input photopeak energy in keV (`0..=10_000`).
    pub input_energy: f64,
    /// Calculated feature rows: Backscatter, Compton Edge, Photopeak, 1st Escape, 2nd Escape.
    pub rows: [PeakFeatureRow; 5],
}

impl PeakFeaturesWindow {
    /// Broadcasts all enabled feature lines to `spectrum_screen`.
    #[allow(dead_code)]
    pub fn apply(&self, spectrum_screen: &mut SpectrumScreen) {
        self.apply_with(&mut |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        });
    }

    /// Invokes `set_line` for each feature row, disabling rows with no valid energy.
    pub fn apply_with(&self, mut set_line: impl FnMut(&'static str, bool, f64, Color32)) {
        for row in &self.rows {
            if let Some(val) = row.energy_kev
                && val > 0.0
            {
                set_line(row.label, row.enabled, val, row.color);
            } else {
                set_line(row.label, false, 0.0, row.color);
            }
        }
    }

    /// Recomputes Backscatter, Compton Edge, Photopeak, and Escape Peak energies
    /// from [`Self::input_energy`].
    pub fn calculate(&mut self) {
        let photopeak = self.input_energy.clamp(0.0, 10_000.0);
        let backscatter = photopeak / (1.0 + 2.0 * photopeak / ELECTRON_REST_MASS_KEV);
        let compton_edge = photopeak - backscatter;
        let (first_escape, second_escape) = if photopeak > PAIR_PRODUCTION_THRESHOLD_KEV {
            (
                Some(photopeak - ELECTRON_REST_MASS_KEV),
                Some(ELECTRON_REST_MASS_KEV.mul_add(-2.0, photopeak)),
            )
        } else {
            (None, None)
        };

        self.rows[0].energy_kev = Some(backscatter);
        self.rows[1].energy_kev = Some(compton_edge);
        self.rows[2].energy_kev = Some(photopeak);
        self.rows[3].energy_kev = first_escape;
        self.rows[4].energy_kev = second_escape;
    }

    /// Removes all peak-feature reference lines from `spectrum_screen`.
    #[allow(dead_code)]
    pub fn clear_lines(&self, spectrum_screen: &mut SpectrumScreen) {
        self.clear_lines_with(&mut |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        });
    }

    /// Invokes `set_line` with `enabled = false` for every feature row.
    pub fn clear_lines_with(&self, mut set_line: impl FnMut(&'static str, bool, f64, Color32)) {
        for row in &self.rows {
            set_line(row.label, false, 0.0, row.color);
        }
    }

    /// Creates a new peak-features calculator initialized to Cs-137 (661.66 keV).
    #[must_use]
    pub fn new() -> Self {
        let mut win = Self {
            input_energy: 661.66,
            rows: [
                PeakFeatureRow {
                    label: "Backscatter",
                    enabled: true,
                    energy_kev: None,
                    color: Color32::from_rgb(80, 200, 255),
                },
                PeakFeatureRow {
                    label: "Compton Edge",
                    enabled: true,
                    energy_kev: None,
                    color: Color32::from_rgb(255, 190, 60),
                },
                PeakFeatureRow {
                    label: "Photopeak",
                    enabled: true,
                    energy_kev: None,
                    color: Color32::from_rgb(90, 230, 120),
                },
                PeakFeatureRow {
                    label: "1st Escape Peak",
                    enabled: true,
                    energy_kev: None,
                    color: Color32::from_rgb(255, 120, 180),
                },
                PeakFeatureRow {
                    label: "2nd Escape Peak",
                    enabled: true,
                    energy_kev: None,
                    color: Color32::from_rgb(200, 130, 255),
                },
            ],
        };
        win.calculate();
        win
    }

    /// Recalculates feature energies when opening the panel.
    pub fn open(&mut self) {
        self.calculate();
    }

    fn render_body(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.horizontal(|ui| {
            ui.label("Input Energy:");
            if crate::gui::widgets::NumberField::new(&mut self.input_energy)
                .id_salt("peak_features_input_energy")
                .range(0.0..=10_000.0)
                .speed(1.0)
                .decimals(2)
                .suffix(" keV")
                .width(128.0 * em)
                .show(ui)
                .changed()
            {
                self.calculate();
            }
        });

        crate::gui::widgets::Divider::horizontal().show(ui);

        form_grid(ui, "peak_features_grid", 4, |ui| {
            for row in &mut self.rows {
                ui.label(row.label);
                Checkbox::new(Bind::bound(&mut row.enabled)).show(ui);
                let text = row
                    .energy_kev
                    .map_or_else(|| MISSING_VALUE.to_string(), |v| format!("{v:.2} keV"));
                ui.add_sized([95.0, 20.0], egui::Label::new(text));
                crate::gui::color_edit_popover(
                    ui,
                    ("peak_feature_color", row.label),
                    format!("{} color", row.label),
                    &mut row.color,
                    true,
                );
                ui.end_row();
            }
        });
    }

    /// Renders the peak features panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked Cancel or OK.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_screen: &mut SpectrumScreen,
        allow_close: bool,
    ) -> bool {
        self.render_contents_with(ui, allow_close, |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        })
    }

    /// Renders the peak-features form and footer, forwarding line updates to
    /// `set_line` and returning `true` when Cancel or OK is clicked.
    pub fn render_contents_with(
        &mut self,
        ui: &mut egui::Ui,
        allow_close: bool,
        mut set_line: impl FnMut(&'static str, bool, f64, Color32),
    ) -> bool {
        let mut close_requested = false;
        let mut apply_requested = false;
        let mut clear_requested = false;

        egui::Panel::bottom(ui.make_persistent_id("peak_features_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                render_footer_bar(
                    ui,
                    |ui| {
                        if Button::new("Remove Lines")
                            .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                            .show(ui)
                            .clicked()
                        {
                            clear_requested = true;
                        }
                    },
                    |ui| {
                        if allow_close
                            && Button::new("Cancel")
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                        {
                            close_requested = true;
                        }
                        if Button::new("Apply")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .clicked()
                        {
                            apply_requested = true;
                        }
                        if allow_close
                            && Button::new("OK")
                                .variant(Variant::PRIMARY)
                                .show(ui)
                                .clicked()
                        {
                            apply_requested = true;
                            close_requested = true;
                        }
                    },
                );
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("peak_features_dock_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.render_body(ui);
                    });
            });

        if clear_requested {
            self.clear_lines_with(&mut set_line);
        }
        if apply_requested {
            self.apply_with(&mut set_line);
        }
        close_requested
    }
}

impl Default for PeakFeaturesWindow {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_peak_features_cs137_and_k40() {
        let mut win = PeakFeaturesWindow::new();
        win.input_energy = 661.66;
        win.calculate();

        let bs = win.rows[0].energy_kev.unwrap();
        let ce = win.rows[1].energy_kev.unwrap();
        let pp = win.rows[2].energy_kev.unwrap();
        assert!((pp - 661.66).abs() < 1e-6);
        assert!((bs - 184.33).abs() < 0.05);
        assert!((ce - 477.33).abs() < 0.05);
        assert!(win.rows[3].energy_kev.is_none());
        assert!(win.rows[4].energy_kev.is_none());

        win.input_energy = 1460.8;
        win.calculate();
        assert!((win.rows[3].energy_kev.unwrap() - 949.8).abs() < 1e-6);
        assert!((win.rows[4].energy_kev.unwrap() - 438.8).abs() < 1e-6);
    }

    #[test]
    fn test_peak_features_window_kittest_ui_actions() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        #[derive(Default)]
        struct State {
            win: PeakFeaturesWindow,
            calls: Vec<(&'static str, bool, f64)>,
            closed: bool,
        }

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    if !st.closed
                        && st
                            .win
                            .render_contents_with(ui, true, |label, enabled, val, _color| {
                                st.calls.push((label, enabled, val));
                            })
                    {
                        st.closed = true;
                    }
                },
                State::default(),
            );

        // Render and verify feature labels
        harness.state_mut().win.open();
        harness.run();
        assert!(harness.query_by_label("Backscatter").is_some());
        assert!(harness.query_by_label("Photopeak").is_some());

        // Click Apply -> 5 calls (3 enabled, 2 disabled for <1022 keV)
        harness.get_by_label("Apply").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().calls[2].1);
        assert!(!harness.state().calls[3].1);

        // Click Remove Lines -> 5 disabled calls
        harness.state_mut().calls.clear();
        harness.get_by_label("Remove Lines").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().calls.iter().all(|(_, en, _)| !*en));

        // Click OK -> applies and signals close
        harness.state_mut().calls.clear();
        harness.get_by_label("OK").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().closed);

        // Re-open and click Cancel -> signals close without applying
        harness.state_mut().closed = false;
        harness.state_mut().win.open();
        harness.state_mut().calls.clear();
        harness.run();
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(harness.state().calls.is_empty());
        assert!(harness.state().closed);
    }
}
