//! Spectrum Info bottom tab listing loaded foreground and background spectra
//! with color pickers, visibility toggles, and management actions.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use crate::gui::widgets::form_grid::{MISSING_VALUE, data_table};
use crate::gui::widgets::table_sort::{SortDir, SortState, cmp_bool, cmp_opt_f64, cmp_str_ci};
use crate::theme_egui::{FromEguiColor, ToEguiColor};
use eframe::egui::{self, Color32};

use luracs_core::{RunManager, SpectrumManager};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpectrumInfoCol {
    Spectrum,
    Type,
    Counts,
    LiveTime,
    RealTime,
    Calibrated,
    Instrument,
}

/// Sortable table of loaded foreground and background spectra with per-row actions.
pub struct SpectrumInfoTab {
    sort: SortState<SpectrumInfoCol>,
    /// Outbound UI actions and core commands queued from row controls.
    pub gui_actions: crate::gui::GuiActionQueue,
}

fn format_hms(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "00:00:00".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_large_u64(val: u64) -> String {
    let s = val.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

impl SpectrumInfoTab {
    /// Creates a new spectrum info tab sorted by spectrum name ascending.
    pub const fn new() -> Self {
        Self {
            sort: SortState::new(SpectrumInfoCol::Spectrum, SortDir::Asc),
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Renders the sortable foreground/background spectrum metadata table.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        _run_manager: &RunManager,
    ) {
        let mut names: Vec<String> = spectrum_manager.spectrum_registry.keys().cloned().collect();
        let sort = self.sort;
        names.sort_by(|a, b| {
            let sa = spectrum_manager.spectrum_registry.get(a);
            let sb = spectrum_manager.spectrum_registry.get(b);
            let ord = match (sa, sb) {
                (Some(sa), Some(sb)) => match sort.column {
                    SpectrumInfoCol::Spectrum => cmp_str_ci(a, b, sort.dir),
                    SpectrumInfoCol::Type => {
                        let ta = if sa.foreground.is_some() {
                            "Foreground"
                        } else {
                            "Background"
                        };
                        let tb = if sb.foreground.is_some() {
                            "Foreground"
                        } else {
                            "Background"
                        };
                        cmp_str_ci(ta, tb, sort.dir)
                    }
                    SpectrumInfoCol::Counts => cmp_opt_f64(
                        sa.foreground
                            .as_ref()
                            .or(sa.background.as_ref())
                            .map(|f| f.y_axis.iter().sum::<f64>()),
                        sb.foreground
                            .as_ref()
                            .or(sb.background.as_ref())
                            .map(|f| f.y_axis.iter().sum::<f64>()),
                        sort.dir,
                    ),
                    SpectrumInfoCol::LiveTime => cmp_opt_f64(
                        sa.foreground
                            .as_ref()
                            .or(sa.background.as_ref())
                            .map(|f| f.live_time),
                        sb.foreground
                            .as_ref()
                            .or(sb.background.as_ref())
                            .map(|f| f.live_time),
                        sort.dir,
                    ),
                    SpectrumInfoCol::RealTime => cmp_opt_f64(
                        sa.foreground
                            .as_ref()
                            .or(sa.background.as_ref())
                            .and_then(|f| f.real_time),
                        sb.foreground
                            .as_ref()
                            .or(sb.background.as_ref())
                            .and_then(|f| f.real_time),
                        sort.dir,
                    ),
                    SpectrumInfoCol::Calibrated => cmp_bool(sa.calibrated, sb.calibrated, sort.dir),
                    SpectrumInfoCol::Instrument => cmp_str_ci(
                        sa.instrument
                            .as_ref()
                            .map_or(MISSING_VALUE, |i| i.name.as_str()),
                        sb.instrument
                            .as_ref()
                            .map_or(MISSING_VALUE, |i| i.name.as_str()),
                        sort.dir,
                    ),
                },
                _ => cmp_str_ci(a, b, sort.dir),
            };
            ord.then_with(|| a.cmp(b))
        });

        if names.is_empty() {
            Notice::new(Tone::Neutral, "No spectra loaded.")
                .layout(NoticeLayout::Centred)
                .sizing(Sizing::Fill)
                .show(ui);
            return;
        }

        let mut toggle_vis: Option<(String, bool)> = None;
        let mut remove_spec: Option<String> = None;
        let mut clear_bkg: Option<String> = None;
        let mut save_spec: Option<String> = None;
        let mut disconnect_dev: Option<String> = None;
        let mut new_color: Option<(String, &'static str, Color32)> = None;

        data_table(ui, "spectrum_info_table", None, |ui| {
            ui.strong("");
            self.sort.header(ui, SpectrumInfoCol::Spectrum, "Spectrum");
            self.sort.header(ui, SpectrumInfoCol::Type, "Type");
            self.sort.header(ui, SpectrumInfoCol::Counts, "Counts");
            self.sort.header(ui, SpectrumInfoCol::LiveTime, "Live Time");
            self.sort.header(ui, SpectrumInfoCol::RealTime, "Real Time");
            self.sort
                .header(ui, SpectrumInfoCol::Calibrated, "Calibrated");
            self.sort
                .header(ui, SpectrumInfoCol::Instrument, "Instrument");
            ui.end_row();

            for name in &names {
                let Some(spect) = spectrum_manager.spectrum_registry.get(name) else {
                    continue;
                };
                let instr_name = spect
                    .instrument
                    .as_ref()
                    .map_or_else(|| MISSING_VALUE.to_string(), |i| i.name.clone());
                let calibrated_str = if spect.calibrated { "True" } else { "False" };
                let show_in_plot = spect.show_in_plot;
                let connection = spect.connection.clone();

                if let Some(fg) = spect.foreground.as_ref() {
                    let mut fg_col = spect.color_foreground.to_egui();
                    ui.horizontal(|ui| {
                        if crate::gui::color_edit_popover(
                            ui,
                            (name.as_str(), "fg_color"),
                            format!("{name} foreground color"),
                            &mut fg_col,
                            true,
                        ) {
                            new_color = Some((name.clone(), "foreground", fg_col));
                        }
                        ui.menu_button("...", |ui| {
                            let vis_label = if show_in_plot { "Hide" } else { "Show" };
                            if Button::new(vis_label)
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                            {
                                toggle_vis = Some((name.clone(), !show_in_plot));
                                ui.close();
                            }
                            if Button::new("Save to Library")
                                .variant(Variant::PRIMARY)
                                .show(ui)
                                .clicked()
                            {
                                save_spec = Some(name.clone());
                                ui.close();
                            }
                            crate::gui::widgets::Divider::horizontal().show(ui);
                            if let Some(conn) = &connection
                                && Button::new("Disconnect & Remove")
                                    .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                                    .show(ui)
                                    .clicked()
                            {
                                disconnect_dev = Some(conn.clone());
                                ui.close();
                            }
                            if Button::new("Remove Spectrum")
                                .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                                .show(ui)
                                .clicked()
                            {
                                remove_spec = Some(name.clone());
                                ui.close();
                            }
                        });
                    });

                    ui.label(name);
                    ui.label("Foreground");
                    ui.label(format_large_u64(fg.total_counts));
                    ui.label(format_hms(fg.live_time));
                    ui.label(
                        fg.real_time
                            .map_or_else(|| MISSING_VALUE.to_string(), format_hms),
                    );
                    ui.label(calibrated_str);
                    ui.label(&instr_name);
                    ui.end_row();
                }

                if let Some(bg) = spect.background.as_ref() {
                    let mut bg_col = spect.color_background.to_egui();
                    ui.horizontal(|ui| {
                        if crate::gui::color_edit_popover(
                            ui,
                            (name.as_str(), "bg_color"),
                            format!("{name} background color"),
                            &mut bg_col,
                            true,
                        ) {
                            new_color = Some((name.clone(), "background", bg_col));
                        }
                        ui.menu_button("...", |ui| {
                            if Button::new("Remove Background")
                                .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                                .show(ui)
                                .clicked()
                            {
                                clear_bkg = Some(name.clone());
                                ui.close();
                            }
                        });
                    });

                    ui.label(name);
                    ui.label("Background");
                    ui.label(format_large_u64(bg.total_counts));
                    ui.label(format_hms(bg.live_time));
                    ui.label(
                        bg.real_time
                            .map_or_else(|| MISSING_VALUE.to_string(), format_hms),
                    );
                    ui.label(calibrated_str);
                    ui.label(&instr_name);
                    ui.end_row();
                }
            }
        });

        if let Some((name, visible)) = toggle_vis {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetSpectrumVisibility { name, visible });
        }
        if let Some((name, role, color)) = new_color {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetSpectrumColor {
                    name,
                    role: role.to_string(),
                    color: color.to_domain(),
                });
        }
        if let Some(name) = clear_bkg {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::ClearSpectrumBackground { name });
        }
        if let Some(name) = save_spec {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SaveSpectrumToLibrary { name });
        }
        if let Some(name) = disconnect_dev {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::DisconnectDevice {
                    name,
                    remove_spectrum: true,
                });
        } else if let Some(name) = remove_spec {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::RemoveSpectrum { name });
        }
    }
}

impl Default for SpectrumInfoTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::PollConfig;
    use luracs_core::ForegroundInput;
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;
    use std::path::Path;

    fn make_data(counts: u64, live_time: f64, real_time: Option<f64>) -> SpectrumData {
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
            channels: 4,
            total_counts: counts,
            live_time,
            real_time,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }
    }

    #[test]
    fn test_spectrum_info_tab_and_formatters() {
        assert_eq!(format_hms(f64::NAN), "00:00:00");
        assert_eq!(format_hms(-5.0), "00:00:00");
        assert_eq!(format_hms(3665.0), "01:01:05");
        assert_eq!(format_large_u64(1_234_567), "1 234 567");

        let dir = std::env::temp_dir().join("luracs_test_spec_info_tab");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, sm, rm): &mut (SpectrumInfoTab, SpectrumManager, RunManager)| {
                    tab.render(ui, sm, rm);
                    for ev in tab.gui_actions.drain() {
                        if let crate::gui::GuiAction::Command(cmd) = ev {
                            sm.handle_command(&cmd, false);
                        }
                    }
                },
                (SpectrumInfoTab::new(), sm, rm),
            );
        harness.run();
        assert!(harness.query_by_label("No spectra loaded.").is_some());

        // Add spectrum with foreground + background + connection
        {
            let sm = &mut harness.state_mut().1;
            sm.create_spectrum("SpecA", 4, Some("Conn1"), false)
                .unwrap();
            sm.set_foreground_spectrum(
                "SpecA",
                ForegroundInput::Raw(make_data(1234, 3665.0, Some(3700.0))),
            )
            .unwrap();
            sm.set_background_spectrum("SpecA", make_data(500, 60.0, None))
                .unwrap();
        }
        harness.run();
        assert!(harness.query_by_label("Foreground").is_some());
        assert!(harness.query_by_label("Background").is_some());
        assert!(harness.query_by_label("1 234").is_some());
        assert!(harness.query_by_label("01:01:05").is_some());

        // Toggle Hide -> Show via foreground "..." menu
        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Hide").click();
        harness.run();
        assert!(!harness.state().1.spectrum_registry["SpecA"].show_in_plot);

        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Show").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry["SpecA"].show_in_plot);

        // Remove Background via background "..." menu (2nd "...")
        harness.query_all_by_label("...").nth(1).unwrap().click();
        harness.run();
        harness.get_by_label("Remove Background").click();
        harness.run();
        assert!(
            harness.state().1.spectrum_registry["SpecA"]
                .background
                .is_none()
        );

        // Disconnect & Remove
        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Disconnect & Remove").click();
        harness.run();

        // Remove Spectrum
        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Remove Spectrum").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry.is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }
}
