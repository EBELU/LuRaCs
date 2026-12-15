//! Peak Features calculator dialog.
//!
//! Computes Backscatter, Compton Edge, Photopeak, 1st Escape Peak, and
//! 2nd Escape Peak energies for a given photopeak energy in keV, and draws
//! or removes the corresponding vertical feature lines on `SpectrumScreen`.
//!
//! Ported from `luracs/gui/dialogs/calc_peak_features.py`.

use eframe::egui::{self, Color32};

use crate::gui::SpectrumScreen;
use crate::gui::chrome::{ViewportShell, WindowPolicy, render_footer_bar};
use crate::gui::widgets::form_grid::{MISSING_VALUE, form_grid};

const PAIR_PRODUCTION_THRESHOLD_KEV: f64 = 1022.0;
const ELECTRON_REST_MASS_KEV: f64 = 511.0;

#[derive(Debug, Clone)]
pub struct PeakFeatureRow {
    pub label: &'static str,
    pub enabled: bool,
    pub energy_kev: Option<f64>,
    pub color: Color32,
}

#[derive(Debug, Clone)]
pub struct PeakFeaturesWindow {
    pub open: bool,
    pub input_energy: f64,
    pub rows: [PeakFeatureRow; 5],
}

impl Default for PeakFeaturesWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl PeakFeaturesWindow {
    #[must_use]
    pub fn new() -> Self {
        let mut win = Self {
            open: false,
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

    pub fn open(&mut self) {
        self.open = true;
        self.calculate();
    }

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

    #[allow(dead_code)]
    pub fn apply(&self, spectrum_screen: &mut SpectrumScreen) {
        self.apply_with(&mut |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        });
    }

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

    #[allow(dead_code)]
    pub fn clear_lines(&self, spectrum_screen: &mut SpectrumScreen) {
        self.clear_lines_with(&mut |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        });
    }

    pub fn clear_lines_with(&self, mut set_line: impl FnMut(&'static str, bool, f64, Color32)) {
        for row in &self.rows {
            set_line(row.label, false, 0.0, row.color);
        }
    }

    fn render_body(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.horizontal(|ui| {
            ui.label("Input Energy:");
            if luracs_ui_kit::NumberField::new(&mut self.input_energy)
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

        luracs_ui_kit::Divider::horizontal().show(ui);

        form_grid(ui, "peak_features_grid", 4, |ui| {
            for row in &mut self.rows {
                ui.label(row.label);
                ui.checkbox(&mut row.enabled, "");
                let text = row
                    .energy_kev
                    .map_or_else(|| MISSING_VALUE.to_string(), |v| format!("{v:.2} keV"));
                ui.add_sized([95.0, 20.0], egui::Label::new(text));
                ui.color_edit_button_srgba(&mut row.color);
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
                        if ui.button("Remove Lines").clicked() {
                            clear_requested = true;
                        }
                    },
                    |ui| {
                        if allow_close && ui.button("Cancel").clicked() {
                            close_requested = true;
                        }
                        if ui.button("Apply").clicked() {
                            apply_requested = true;
                        }
                        if allow_close && ui.button("OK").clicked() {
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

    pub fn render(&mut self, ui: &egui::Ui, spectrum_screen: &mut SpectrumScreen) {
        self.render_with(ui, |label, enabled, val, color| {
            spectrum_screen.set_feature_line(label, enabled, val, color);
        });
    }

    pub fn render_with(
        &mut self,
        ui: &egui::Ui,
        mut set_line: impl FnMut(&'static str, bool, f64, Color32),
    ) {
        if !self.open {
            return;
        }

        let mut close_requested = false;
        let mut apply_requested = false;
        let mut clear_requested = false;

        let outcome = ViewportShell::new(
            "peak_features_window",
            "Peak Features",
            WindowPolicy::Fixed {
                base_size: [380.0, 250.0],
            },
        )
        .show(
            ui,
            |ui| {
                self.render_body(ui);
            },
            |ui| {
                if ui.button("Remove Lines").clicked() {
                    clear_requested = true;
                }
            },
            |ui| {
                if ui.button("Cancel").clicked() {
                    close_requested = true;
                }
                if ui.button("Apply").clicked() {
                    apply_requested = true;
                }
                if ui.button("OK").clicked() {
                    apply_requested = true;
                    close_requested = true;
                }
            },
        );
        close_requested |= outcome.close_requested;

        if clear_requested {
            self.clear_lines_with(&mut set_line);
        }
        if apply_requested {
            self.apply_with(&mut set_line);
        }
        self.open = !close_requested;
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
        }

        let mut harness = Harness::builder()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    st.win.render_with(ui, |label, enabled, val, _color| {
                        st.calls.push((label, enabled, val));
                    });
                },
                State::default(),
            );

        // Closed by default
        harness.run();
        assert!(harness.query_by_label("Apply").is_none());

        // Open and render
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

        // Click OK -> applies and closes
        harness.state_mut().calls.clear();
        harness.get_by_label("OK").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(!harness.state().win.open);

        // Re-open and click Cancel -> closes without applying
        harness.state_mut().win.open();
        harness.state_mut().calls.clear();
        harness.run();
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(harness.state().calls.is_empty());
        assert!(!harness.state().win.open);
    }
}
