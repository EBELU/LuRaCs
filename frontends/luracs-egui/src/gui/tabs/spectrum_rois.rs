//! Spectrum ROIs bottom tab displaying fitted ROI parameters and counts, a CPS
//! display toggle, CSV export, and a detailed ROI Info viewer modal.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use eframe::egui;

use crate::gui::chrome::{ModalOutcome, ModalShell};
use crate::gui::layout::toolbar;
use crate::gui::widgets::form_grid::{MISSING_VALUE, data_table};
use crate::gui::widgets::table_sort::{SortDir, SortState, cmp_opt_f64, cmp_str_ci};
use crate::gui::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_core::SpectrumManager;
use luracs_domain::CountField;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoiTableCol {
    Roi,
    Spectrum,
    Lower,
    Upper,
    PeakCenter,
    Fwhm,
    PeakArea,
    RoiCounts,
    NCounts,
    BCounts,
    Nuclide,
    PhotoPeak,
    PeakDiff,
}

/// Sortable table of spectrum ROIs with CPS scaling, CSV export, and an info modal.
pub struct SpectrumRoisTab {
    cps: bool,
    sort: SortState<RoiTableCol>,
    info_open: bool,
    info_selected_tag: String,
    export_slot: PendingFileSlot<Option<std::path::PathBuf>>,
    /// Outbound UI actions and core commands queued from toolbar and row interactions.
    pub gui_actions: crate::gui::GuiActionQueue,
}

fn format_count(val: Option<f64>, cps: bool) -> String {
    match val {
        Some(v) if cps => format!("{v:.4} CPS"),
        Some(v) => format_grouped_int(v.round() as i64),
        None => MISSING_VALUE.to_string(),
    }
}

fn format_grouped_int(v: i64) -> String {
    let neg = v < 0;
    let s = v.unsigned_abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 1);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

fn format_roi_info_text(tag: &str, spectrum_manager: &SpectrumManager) -> String {
    if tag.is_empty() {
        return "No ROI selected.".to_string();
    }
    let mut spec_names: Vec<String> = spectrum_manager.spectrum_registry.keys().cloned().collect();
    spec_names.sort();

    let mut sections = Vec::new();
    for spec_name in spec_names {
        let Some(spec) = spectrum_manager.spectrum_registry.get(&spec_name) else {
            continue;
        };
        let Some(roi) = spec.rois.get(tag) else {
            continue;
        };
        let header = format!("| {spec_name} |");
        let sep = "=".repeat(header.len());
        let mut lines = vec![
            sep.clone(),
            header,
            sep,
            format!("Tag: {}", roi.tag),
            format!("Spectrum: {}", roi.spectrum),
            format!("Alias: {}", roi.alias),
            format!(
                "ROI Bound: ({:.3}, {:.3})",
                roi.roi_bound.0, roi.roi_bound.1
            ),
            format!(
                "Region Bound: ({:.3}, {:.3})",
                roi.region_bound.0, roi.region_bound.1
            ),
            format!("ROI Counts: {:.5}", roi.roi_counts),
            format!("Live Time: {:.5}", roi.live_time),
            format!("Background Type: {:?}", roi.bkg_type),
            format!("Fit Type: {:?}", roi.fit_type),
        ];
        if let Some(f) = &roi.fit {
            lines.extend([
                String::new(),
                "-- Fit Info --".to_string(),
                format!(
                    "Region: [{}, {}]",
                    f.region_lower
                        .map_or_else(|| MISSING_VALUE.into(), |v| format!("{v:.5}")),
                    f.region_upper
                        .map_or_else(|| MISSING_VALUE.into(), |v| format!("{v:.5}")),
                ),
                format!("Bounds: [{:.5}, {:.5}]", f.lower, f.upper),
                format!("A = {:.5} ± {:.5}", f.a(), f.a_err()),
                format!("mu = {:.5} ± {:.5}", f.mu(), f.mu_err()),
                format!("sigma = {:.5} ± {:.5}", f.sigma(), f.sigma_err()),
                format!("FWHM = {:.5} ± {:.5}", f.fwhm(), f.fwhm_err()),
                format!("G = {:.5}", f.g),
                format!("B = {:.5}", f.b),
                format!("N = {:.5}", f.n),
                format!("Peak Counts = {:.5}", f.peak_area),
            ]);
        } else {
            lines.push("\n-- No Fit --".to_string());
        }
        sections.push(lines.join("\n"));
    }

    if sections.is_empty() {
        "No spectrum data for this ROI.".to_string()
    } else {
        sections.join("\n\n")
    }
}

fn format_val_err(val: Option<f64>, err: Option<f64>, cps: bool) -> String {
    match (val, err) {
        (Some(v), Some(e)) if cps => format!("{v:.4} ± {e:.4} CPS"),
        (Some(v), Some(e)) => format!(
            "{} ± {}",
            format_grouped_int(v.round() as i64),
            format_grouped_int(e.round() as i64)
        ),
        _ => MISSING_VALUE.to_string(),
    }
}

fn render_roi_row(
    ui: &mut egui::Ui,
    spec_name: &str,
    show_in_plot: bool,
    roi: &luracs_domain::Roi,
    cps: bool,
    is_selected: bool,
) -> bool {
    if !show_in_plot {
        let clicked = Button::new(roi.alias.clone())
            .variant(if is_selected {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .show(ui)
            .clicked();
        ui.label(spec_name);
        ui.label(format!("{:.0} keV", roi.roi_bound.0));
        ui.label(format!("{:.0} keV", roi.roi_bound.1));
        ui.label("Spectrum Hidden");
        for _ in 0..8 {
            ui.label(MISSING_VALUE);
        }
        ui.end_row();
        return clicked;
    }

    let roi_counts = format_count(roi.get_count_data(CountField::RoiCounts, cps), cps);

    let clicked = if let Some(fit) = &roi.fit {
        let peak_area = format_val_err(
            roi.get_count_data(CountField::PeakArea, cps),
            roi.get_count_data(CountField::PeakAreaErr, cps),
            cps,
        );
        let n_str = format_val_err(
            roi.get_count_data(CountField::N, cps),
            roi.get_count_data(CountField::NErr, cps),
            cps,
        );
        let b_str = format_val_err(
            roi.get_count_data(CountField::B, cps),
            roi.get_count_data(CountField::BErr, cps),
            cps,
        );

        let (nuc_name, photo_peak, diff_str) = roi.emission.as_ref().map_or_else(
            || {
                (
                    MISSING_VALUE.into(),
                    MISSING_VALUE.into(),
                    MISSING_VALUE.into(),
                )
            },
            |em| {
                let n = em
                    .parent_nuclide
                    .as_ref()
                    .map_or_else(|| "Annihilation".into(), |id| id.to_name());
                if let Some(ekev) = &em.energy_kev {
                    let e = ekev.value.mean();
                    (n, format!("{e:.2} keV"), format!("{:.3} keV", fit.mu() - e))
                } else {
                    (n, MISSING_VALUE.into(), MISSING_VALUE.into())
                }
            },
        );

        let clicked = Button::new(roi.alias.clone())
            .variant(if is_selected {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .show(ui)
            .clicked();
        ui.label(spec_name);
        ui.label(format!("{:.0} keV", fit.lower));
        ui.label(format!("{:.0} keV", fit.upper));
        ui.label(format!("{:.2} ± {:.2} keV", fit.mu(), fit.mu_err()));
        ui.label(format!("{:.2} ± {:.2} keV", fit.fwhm(), fit.fwhm_err()));
        ui.label(peak_area);
        ui.label(roi_counts);
        ui.label(n_str);
        ui.label(b_str);
        ui.label(nuc_name);
        ui.label(photo_peak);
        ui.label(diff_str);
        clicked
    } else {
        let clicked = Button::new(roi.alias.clone())
            .variant(if is_selected {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .show(ui)
            .clicked();
        ui.label(spec_name);
        ui.label(format!("{:.0} keV", roi.roi_bound.0));
        ui.label(format!("{:.0} keV", roi.roi_bound.1));
        ui.label("No Fit");
        ui.label(MISSING_VALUE);
        ui.label(MISSING_VALUE);
        ui.label(roi_counts);
        for _ in 0..5 {
            ui.label(MISSING_VALUE);
        }
        clicked
    };
    ui.end_row();
    clicked
}

/// One `(spectrum name, shown in plot, ROI)` entry per table row, ordered by ROI tag then
/// spectrum name, honouring ROI ownership. Shared by the table and the CSV export.
fn roi_rows<'a>(
    spectrum_manager: &'a SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
) -> Vec<(&'a str, bool, &'a luracs_domain::Roi)> {
    let mut spec_names: Vec<&String> = spectrum_manager.spectrum_registry.keys().collect();
    spec_names.sort();
    let mut roi_tags: Vec<&String> = roi_manager.registry().keys().collect();
    roi_tags.sort();

    let mut rows = Vec::new();
    for tag in roi_tags {
        let Some(base_roi) = roi_manager.get_roi(tag) else {
            continue;
        };
        for spec_name in &spec_names {
            if let Some(owner) = &base_roi.owner_spectrum
                && owner != *spec_name
            {
                continue;
            }
            let Some(spec) = spectrum_manager.spectrum_registry.get(*spec_name) else {
                continue;
            };
            let Some(roi) = spec.rois.get(tag) else {
                continue;
            };
            rows.push((spec_name.as_str(), spec.show_in_plot, roi));
        }
    }
    rows
}

fn sort_roi_rows(
    rows: &mut [(&str, bool, &luracs_domain::Roi)],
    sort: SortState<RoiTableCol>,
    cps: bool,
) {
    let scale = |roi: &luracs_domain::Roi, v: Option<f64>| -> Option<f64> {
        if cps && roi.live_time > 0.0 {
            v.map(|x| x / roi.live_time)
        } else {
            v
        }
    };
    let photo_peak = |roi: &luracs_domain::Roi| -> Option<f64> {
        roi.emission
            .as_ref()
            .and_then(|e| e.energy_kev.as_ref())
            .map(|q| q.value.mean())
    };
    let peak_diff = |roi: &luracs_domain::Roi| -> Option<f64> {
        let mu = roi.get_count_data(CountField::Mu, false)?;
        let e = photo_peak(roi)?;
        Some(mu - e)
    };
    let nuclide_name = |roi: &luracs_domain::Roi| -> String {
        roi.emission
            .as_ref()
            .and_then(|e| e.parent_nuclide.as_ref())
            .map_or_else(String::new, ToString::to_string)
    };

    rows.sort_by(|(sa, _, ra), (sb, _, rb)| {
        let ord = match sort.column {
            RoiTableCol::Roi => cmp_str_ci(&ra.alias, &rb.alias, sort.dir),
            RoiTableCol::Spectrum => cmp_str_ci(sa, sb, sort.dir),
            RoiTableCol::Lower => cmp_opt_f64(Some(ra.roi_bound.0), Some(rb.roi_bound.0), sort.dir),
            RoiTableCol::Upper => cmp_opt_f64(Some(ra.roi_bound.1), Some(rb.roi_bound.1), sort.dir),
            RoiTableCol::PeakCenter => cmp_opt_f64(
                ra.get_count_data(CountField::Mu, false),
                rb.get_count_data(CountField::Mu, false),
                sort.dir,
            ),
            RoiTableCol::Fwhm => cmp_opt_f64(
                ra.get_count_data(CountField::Fwhm, false),
                rb.get_count_data(CountField::Fwhm, false),
                sort.dir,
            ),
            RoiTableCol::PeakArea => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::PeakArea, false)),
                scale(rb, rb.get_count_data(CountField::PeakArea, false)),
                sort.dir,
            ),
            RoiTableCol::RoiCounts => cmp_opt_f64(
                scale(ra, Some(ra.roi_counts)),
                scale(rb, Some(rb.roi_counts)),
                sort.dir,
            ),
            RoiTableCol::NCounts => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::N, false)),
                scale(rb, rb.get_count_data(CountField::N, false)),
                sort.dir,
            ),
            RoiTableCol::BCounts => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::B, false)),
                scale(rb, rb.get_count_data(CountField::B, false)),
                sort.dir,
            ),
            RoiTableCol::Nuclide => cmp_str_ci(&nuclide_name(ra), &nuclide_name(rb), sort.dir),
            RoiTableCol::PhotoPeak => cmp_opt_f64(photo_peak(ra), photo_peak(rb), sort.dir),
            RoiTableCol::PeakDiff => cmp_opt_f64(peak_diff(ra), peak_diff(rb), sort.dir),
        };
        ord.then_with(|| ra.tag.cmp(&rb.tag))
            .then_with(|| sa.cmp(sb))
    });
}

impl SpectrumRoisTab {
    /// Write the ROI table to the CSV path chosen in the save dialog (if one has completed).
    fn finish_csv_export(
        &mut self,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        modal_stack: &mut Vec<Modal>,
    ) {
        let Some(Some(path)) = self.export_slot.take_ready() else {
            return;
        };
        let mut rows = roi_rows(spectrum_manager, roi_manager);
        sort_roi_rows(&mut rows, self.sort, self.cps);
        let result = luracs_io::csv_export::rois_with_spectrum(
            rows.iter().map(|(spec, _, roi)| (*spec, *roi)),
            &path,
        );
        let path = path.with_extension("csv");
        match result {
            Ok(()) => modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                "ROIs Exported",
                format!("Saved {} ROI rows to {}", rows.len(), path.display()),
            )))),
            Err(e) => {
                tracing::error!(path = %path.display(), error = %e, "Failed to export ROI table");
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "ROI Export Failed",
                    e.to_string(),
                ))));
            }
        }
    }

    /// Returns `true` while the ROI Info viewer modal is open.
    #[must_use]
    pub const fn is_modal_open(&self) -> bool {
        self.info_open
    }

    /// Creates a new spectrum ROIs tab sorted by lower energy bound ascending.
    pub const fn new() -> Self {
        Self {
            cps: false,
            sort: SortState::new(RoiTableCol::Lower, SortDir::Asc),
            info_open: false,
            info_selected_tag: String::new(),
            export_slot: PendingFileSlot::new(),
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Renders the ROI toolbar, sortable table, and optional ROI Info modal.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        modal_stack: &mut Vec<Modal>,
        use_chi2_weight: bool,
    ) {
        let _ = use_chi2_weight;
        self.finish_csv_export(spectrum_manager, roi_manager, modal_stack);
        ui.add_enabled_ui(!self.info_open, |ui| {
            self.render_toolbar(ui, spectrum_manager, roi_manager, modal_stack);
            crate::gui::widgets::Divider::horizontal().show(ui);
            self.render_roi_table(ui, spectrum_manager, roi_manager);
        });

        if self.info_open {
            self.render_info_dialog(ui, spectrum_manager, roi_manager);
        }
    }

    fn render_info_dialog(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
    ) {
        let mut tags: Vec<String> = roi_manager.registry().keys().cloned().collect();
        tags.sort();
        if !tags.contains(&self.info_selected_tag) {
            self.info_selected_tag = tags.first().cloned().unwrap_or_default();
        }

        let outcome = ModalShell::new("roi_info_viewer_modal", "ROI Info Viewer")
            .max_width(560.0)
            .primary_label("Close")
            .cancel_label(None)
            .show(ui, |ui| {
                let selected_label = roi_manager
                    .get_roi(&self.info_selected_tag)
                    .map_or_else(|| MISSING_VALUE.to_string(), |r| r.alias.clone());

                let mut copy_clicked = false;
                toolbar(ui, |ui| {
                    crate::gui::widgets::CraftSelect::pairs(
                        "roi_info_combo",
                        &mut self.info_selected_tag,
                        tags.iter().map(|tag| {
                            let label = roi_manager
                                .get_roi(tag)
                                .map_or_else(|| tag.clone(), |r| r.alias.clone());
                            (tag.clone(), label)
                        }),
                    )
                    .a11y_label("ROI")
                    .unlisted_label(&selected_label)
                    .width(180.0)
                    .show(ui);

                    if Button::new("Copy")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        copy_clicked = true;
                    }
                });

                let text = format_roi_info_text(&self.info_selected_tag, spectrum_manager);
                if copy_clicked {
                    ui.ctx().copy_text(text.clone());
                }

                crate::gui::widgets::Divider::horizontal().show(ui);

                egui::ScrollArea::both()
                    .id_salt("roi_info_text_scroll")
                    .auto_shrink([false, false])
                    .max_height(280.0)
                    .show(ui, |ui| {
                        ui.monospace(&text);
                    });
            });

        if matches!(outcome, ModalOutcome::Confirmed | ModalOutcome::Cancelled) {
            self.info_open = false;
        }
    }

    fn render_roi_table(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
    ) {
        let mut rows = roi_rows(spectrum_manager, roi_manager);
        if rows.is_empty() {
            Notice::new(Tone::Neutral, "No ROIs.")
                .layout(NoticeLayout::Centred)
                .sizing(Sizing::Fill)
                .show(ui);
            return;
        }
        sort_roi_rows(&mut rows, self.sort, self.cps);

        let selected_roi = roi_manager.selected_roi();
        let mut clicked_roi: Option<(String, String)> = None;

        data_table(ui, "spectrum_rois_table", None, |ui| {
            for (col, label) in [
                (RoiTableCol::Roi, "ROI"),
                (RoiTableCol::Spectrum, "Spectrum"),
                (RoiTableCol::Lower, "Lower"),
                (RoiTableCol::Upper, "Upper"),
                (RoiTableCol::PeakCenter, "Peak Center"),
                (RoiTableCol::Fwhm, "FWHM"),
                (RoiTableCol::PeakArea, "Peak Area"),
                (RoiTableCol::RoiCounts, "ROI Counts"),
                (RoiTableCol::NCounts, "N Counts"),
                (RoiTableCol::BCounts, "B Counts"),
                (RoiTableCol::Nuclide, "Nuclide"),
                (RoiTableCol::PhotoPeak, "Photo Peak"),
                (RoiTableCol::PeakDiff, "Peak Difference"),
            ] {
                self.sort.header(ui, col, label);
            }
            ui.end_row();

            for (spec_name, show_in_plot, roi) in &rows {
                let is_selected = selected_roi == Some(roi.tag.as_str());
                if render_roi_row(ui, spec_name, *show_in_plot, roi, self.cps, is_selected) {
                    clicked_roi = Some(((*spec_name).to_owned(), roi.tag.clone()));
                }
            }
        });

        if let Some((spectrum, roi_tag)) = clicked_roi {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SelectRoi(Some(roi_tag.clone())));
            self.gui_actions.push(crate::gui::GuiAction::SetSelection(
                crate::gui::workbench::SelectionContext::Roi { spectrum, roi_tag },
            ));
        }
    }

    fn render_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        modal_stack: &mut Vec<Modal>,
    ) {
        let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(
                tokens.size.pad_sm as i8,
                tokens.size.gap_xs as i8,
            ))
            .show(ui, |ui| {
                toolbar(ui, |ui| {
                    if Button::new("Clear ROIs")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                            "Clear ROIs",
                            "Clear all ROIs?",
                            ConfirmAction::ClearAllRois,
                        ))));
                    }
                    if Button::new("ROI Info")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        self.info_open = true;
                        if self.info_selected_tag.is_empty()
                            && let Some(first) = roi_manager.registry().keys().min()
                        {
                            self.info_selected_tag = first.clone();
                        }
                    }
                    if Checkbox::new(Bind::bound(&mut self.cps))
                        .label("CPS")
                        .show(ui)
                        .value()
                        .is_some()
                    {
                        self.gui_actions
                            .push_cmd(luracs_core::AppCommand::SetRoiCps(self.cps));
                    }
                    let has_rows = !roi_rows(spectrum_manager, roi_manager).is_empty();
                    if Button::new("Export to CSV")
                        .variant(Variant::SECONDARY)
                        .enabled(has_rows)
                        .show(ui)
                        .clicked()
                    {
                        let dlg = crate::gui::FileDialog::save()
                            .filter("CSV", &["csv"])
                            .file_name("spectrum_rois.csv");
                        self.export_slot.save_file(ui.ctx(), dlg);
                    }
                });
            });
    }
}

impl Default for SpectrumRoisTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_core::theme::ColorScheme;
    use luracs_core::{ForegroundInput, NewRoi};
    use luracs_domain::{Emission, SpectrumData};
    use luracs_numerics::{BkgType, FitType};
    use ndarray::Array1;
    use std::path::Path;

    #[test]
    fn roi_info_viewer_has_copy_and_horizontal_scroll() {
        let dir = std::env::temp_dir().join("luracs_test_roi_info_viewer_modal");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut rm = luracs_core::RoiManager::new();
        let fg = SpectrumData {
            y_axis: Array1::from_vec(vec![10.0; 100]),
            channels: 100,
            total_counts: 1000,
            live_time: 10.0,
            real_time: Some(10.0),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        sm.create_spectrum(
            "VeryLongSpectrumNameForHorizontalScrollCheck",
            100,
            None,
            false,
        )
        .unwrap();
        sm.set_foreground_spectrum(
            "VeryLongSpectrumNameForHorizontalScrollCheck",
            ForegroundInput::Raw(fg),
        )
        .unwrap();
        let mut roi = NewRoi::new(40.0, 60.0);
        roi.alias = Some("RoiInfoModalTest".into());
        let tag = rm.add_roi(roi);
        rm.on_roi_change(&mut sm.spectrum_registry, &tag, false, false);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sm, rm, modals): &mut (
                    SpectrumRoisTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Vec<Modal>,
                )| {
                    tab.render(ui, sm, rm, modals, false);
                },
                (SpectrumRoisTab::default(), sm, rm, Vec::new()),
            );

        harness.run();
        harness.get_by_label("ROI Info").click();
        harness.run();

        assert!(harness.state().0.info_open);
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::Dialog, "ROI Info Viewer")
                .is_some()
        );
        assert!(
            harness.query_by_label("Copy").is_some(),
            "ROI Info Viewer must have a Copy button"
        );
        harness.get_by_label("Copy").click();
        harness.step();

        // Escape dismisses ModalShell
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            !harness.state().0.info_open,
            "Escape must dismiss ROI Info Viewer"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_spectrum_rois_tab_kittest_and_formatters() {
        assert_eq!(format_count(Some(1234.0), false), "1 234");
        assert_eq!(format_count(Some(1.25), true), "1.2500 CPS");
        assert_eq!(format_count(None, false), MISSING_VALUE);
        assert_eq!(format_val_err(Some(10.0), Some(2.0), false), "10 ± 2");
        assert_eq!(
            format_val_err(Some(1.5), Some(0.25), true),
            "1.5000 ± 0.2500 CPS"
        );
        assert_eq!(format_val_err(None, Some(1.0), false), MISSING_VALUE);
        assert_eq!(format_grouped_int(-1234), "-1 234");

        let dir = std::env::temp_dir().join("luracs_test_spec_rois_tab");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        let roi_mgr = luracs_core::RoiManager::new();
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sm, rm, modals): &mut (
                    SpectrumRoisTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Vec<Modal>,
                )| {
                    tab.render(ui, sm, rm, modals, false);
                    for ev in tab.gui_actions.drain() {
                        if let crate::gui::GuiAction::Command(cmd) = ev {
                            rm.handle_command(&cmd, &mut sm.spectrum_registry, false);
                        }
                    }
                },
                (SpectrumRoisTab::default(), sm, roi_mgr, Vec::new()),
            );

        // 1. Empty state
        harness.run();
        assert!(harness.query_by_label("No ROIs.").is_some());
        assert_eq!(
            format_roi_info_text("", &harness.state().1),
            "No ROI selected."
        );
        assert_eq!(
            format_roi_info_text("missing", &harness.state().1),
            "No spectrum data for this ROI."
        );

        // 2. Populate Gaussian + No-Fit ROIs and a visible + hidden spectrum
        {
            let (_, sm, rm, _) = harness.state_mut();
            let y: Array1<f64> = (0..100)
                .map(|i| {
                    let d = i as f64 - 50.0;
                    300.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 10.0)
                })
                .collect();
            let fg = SpectrumData {
                y_axis: y,
                channels: 100,
                total_counts: 1000,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            };
            sm.create_spectrum("VisSpec", 100, None, false).unwrap();
            sm.set_foreground_spectrum("VisSpec", ForegroundInput::Raw(fg.clone()))
                .unwrap();

            sm.create_spectrum("HiddenSpec", 100, None, false).unwrap();
            sm.set_foreground_spectrum("HiddenSpec", ForegroundInput::Raw(fg))
                .unwrap();
            sm.update_visibility("HiddenSpec", false).unwrap();

            let mut gauss = NewRoi::new(40.0, 60.0);
            gauss.alias = Some("Gauss50".into());
            gauss.fit_type = FitType::Gaussian;
            gauss.bkg_type = BkgType::Linear;
            gauss.emission = Some(Emission::annihilation());
            let g_tag = rm.add_roi(gauss);
            rm.on_roi_change(&mut sm.spectrum_registry, &g_tag, false, false);

            let mut nofit = NewRoi::new(10.0, 20.0);
            nofit.alias = Some("Plain15".into());
            nofit.fit_type = FitType::None;
            let n_tag = rm.add_roi(nofit);
            rm.on_roi_change(&mut sm.spectrum_registry, &n_tag, false, false);
        }
        harness.run();
        assert!(harness.query_all_by_label("Gauss50").next().is_some());
        assert!(harness.query_all_by_label("Plain15").next().is_some());
        assert!(harness.query_all_by_label("No Fit").next().is_some());
        assert!(
            harness
                .query_all_by_label("Spectrum Hidden")
                .next()
                .is_some()
        );
        assert!(harness.query_all_by_label("Annihilation").next().is_some());

        // 3. Toggle CPS checkbox
        harness.get_by_label("CPS").click();
        harness.run();
        assert!(harness.state().0.cps);
        assert!(harness.state().2.spectrum_is_cps());

        // 4. Clear ROIs pushes confirmation modal onto modal_stack
        harness.get_by_label("Clear ROIs").click();
        harness.run();
        assert_eq!(harness.state().3.len(), 1);

        // 5. Open ROI Info Viewer
        harness.get_by_label("ROI Info").click();
        harness.run();
        assert!(harness.state().0.info_open);
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::Dialog, "ROI Info Viewer")
                .is_some()
        );

        // 6. CSV export: the "Export to CSV" button is enabled and a chosen path is written.
        assert!(harness.query_by_label("Export to CSV").is_some());
        let csv_path = dir.join("roi_table.csv");
        harness
            .state_mut()
            .0
            .export_slot
            .set_ready_for_test(Some(csv_path.clone()));
        harness.run();
        let text = std::fs::read_to_string(&csv_path).unwrap();
        let mut lines = text.lines();
        assert!(lines.next().unwrap().starts_with("Spectrum,Alias,"));
        let body: Vec<&str> = lines.collect();
        // 2 ROIs x 2 spectra (both visible and hidden spectra are listed in the table)
        assert_eq!(body.len(), 4);
        assert!(body.iter().any(|l| l.starts_with("VisSpec,Gauss50,")));
        assert!(body.iter().any(|l| l.starts_with("HiddenSpec,Plain15,")));
        assert_eq!(harness.state().3.len(), 2, "success modal pushed");

        drop(std::fs::remove_dir_all(&dir));
    }
}
