//! Spectrum ROIs bottom tab displaying fitted ROI parameters and counts, a CPS
//! display toggle, CSV export, and a detailed ROI Info viewer modal.

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource, Selection, SelectionChange};
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{
    Bind, CollectionEvent, ColumnAlign, ColumnEvent, ColumnSort, ColumnSpec, Props as _,
    SelectMode, Show as _, ShowCollection as _, Sizing,
};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::display::{Shade, Text};
use craft_ui_widgets::list::ListRow;
use craft_ui_widgets::table::{Table, sort_rows};
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::chrome::{ModalOutcome, ModalShell};
use luracs_egui_kit::layout::toolbar;
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_opt_f64, cmp_str_ci};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_core::SpectrumManager;
use luracs_domain::CountField;

const COL_ROI: ColumnKey = ColumnKey::new("roi");
const COL_SPECTRUM: ColumnKey = ColumnKey::new("spectrum");
const COL_LOWER: ColumnKey = ColumnKey::new("lower");
const COL_UPPER: ColumnKey = ColumnKey::new("upper");
const COL_PEAK_CENTER: ColumnKey = ColumnKey::new("peak_center");
const COL_FWHM: ColumnKey = ColumnKey::new("fwhm");
const COL_PEAK_AREA: ColumnKey = ColumnKey::new("peak_area");
const COL_ROI_COUNTS: ColumnKey = ColumnKey::new("roi_counts");
const COL_N_COUNTS: ColumnKey = ColumnKey::new("n_counts");
const COL_B_COUNTS: ColumnKey = ColumnKey::new("b_counts");
const COL_PHOTOFRACTION: ColumnKey = ColumnKey::new("photofraction");
const COL_NUCLIDE: ColumnKey = ColumnKey::new("nuclide");
const COL_PHOTO_PEAK: ColumnKey = ColumnKey::new("photo_peak");
const COL_PEAK_DIFF: ColumnKey = ColumnKey::new("peak_diff");

/// Sortable table of spectrum ROIs with CPS scaling, CSV export, and an info modal.
pub struct SpectrumRoisTab {
    cps: bool,
    sort: ColumnSort,
    selected_row: Option<RoiRowKey>,
    info_open: bool,
    info_selected_tag: String,
    save_ref_rois_open: bool,
    save_ref_rois_name: String,
    export_slot: PendingFileSlot<Option<std::path::PathBuf>>,
    /// Outbound UI actions and core commands queued from toolbar and row interactions.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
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

type RoiRowKey = (String, String);

/// Computes photofraction (`100 * net_or_gross_roi_counts / total_spectrum_counts`).
fn photofraction_pct(roi: &luracs_domain::Roi, total_counts: f64) -> Option<f64> {
    if !(total_counts.is_finite() && total_counts > 0.0) {
        return None;
    }
    let roi_counts = roi
        .get_count_data(CountField::N, false)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(roi.roi_counts);
    (roi_counts.is_finite() && roi_counts > 0.0).then_some(100.0 * roi_counts / total_counts)
}

struct RoiTableSource<'a>(&'a [(&'a str, bool, f64, &'a luracs_domain::Roi)]);

impl DisplayOrder<RoiRowKey> for RoiTableSource<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> RoiRowKey {
        let (spec, _, _, roi) = &self.0[at];
        ((*spec).to_owned(), roi.tag.clone())
    }

    fn index_of(&self, key: &RoiRowKey) -> Option<usize> {
        self.0
            .iter()
            .position(|(spec, _, _, roi)| *spec == key.0 && roi.tag == key.1)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|(_, _, _, roi)| std::borrow::Cow::Borrowed(roi.alias.as_str()))
    }
}

impl ItemSource<RoiRowKey> for RoiTableSource<'_> {}

fn roi_table_columns() -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::new(COL_ROI, "ROI", ColumnWidth::Content)
            .at_least(48.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_SPECTRUM, "Spectrum", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_LOWER, "Lower", ColumnWidth::Content)
            .at_least(56.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_UPPER, "Upper", ColumnWidth::Content)
            .at_least(56.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_PEAK_CENTER, "Peak Center", ColumnWidth::Content)
            .at_least(84.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_FWHM, "FWHM", ColumnWidth::Content)
            .at_least(56.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_PEAK_AREA, "Peak Area", ColumnWidth::Content)
            .at_least(76.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_ROI_COUNTS, "ROI Counts", ColumnWidth::Content)
            .at_least(80.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_N_COUNTS, "N Counts", ColumnWidth::Content)
            .at_least(72.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_B_COUNTS, "B Counts", ColumnWidth::Content)
            .at_least(72.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_PHOTOFRACTION, "Photofraction", ColumnWidth::Content)
            .at_least(88.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_NUCLIDE, "Nuclide", ColumnWidth::Content)
            .at_least(64.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_PHOTO_PEAK, "Photo Peak", ColumnWidth::Content)
            .at_least(80.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_PEAK_DIFF, "Peak Difference", ColumnWidth::Content)
            .at_least(100.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
    ]
}

fn build_roi_list_row<'a>(
    spec_name: &str,
    show_in_plot: bool,
    total_counts: f64,
    roi: &luracs_domain::Roi,
    cps: bool,
    cells: &[(ColumnKey, egui::Rect)],
    row_state: craft_ui_contract::contract::RowState,
) -> ListRow<'a> {
    let base = ListRow::new(roi.alias.clone())
        .cells(cells)
        .state(row_state)
        .cell(COL_SPECTRUM, spec_name.to_owned());

    if !show_in_plot {
        return base
            .cell(COL_LOWER, format!("{:.0} keV", roi.roi_bound.0))
            .cell(COL_UPPER, format!("{:.0} keV", roi.roi_bound.1))
            .cell(COL_PEAK_CENTER, "Spectrum Hidden")
            .cell(COL_FWHM, MISSING_VALUE)
            .cell(COL_PEAK_AREA, MISSING_VALUE)
            .cell(COL_ROI_COUNTS, MISSING_VALUE)
            .cell(COL_N_COUNTS, MISSING_VALUE)
            .cell(COL_B_COUNTS, MISSING_VALUE)
            .cell(COL_PHOTOFRACTION, MISSING_VALUE)
            .cell(COL_NUCLIDE, MISSING_VALUE)
            .cell(COL_PHOTO_PEAK, MISSING_VALUE)
            .cell(COL_PEAK_DIFF, MISSING_VALUE);
    }

    let pf_str = photofraction_pct(roi, total_counts)
        .map_or_else(|| MISSING_VALUE.to_string(), |pct| format!("{pct:.2}%"));

    let roi_counts = format_count(roi.get_count_data(CountField::RoiCounts, cps), cps);

    if let Some(fit) = &roi.fit {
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
                    MISSING_VALUE.to_string(),
                    MISSING_VALUE.to_string(),
                    MISSING_VALUE.to_string(),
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

        base.cell(COL_LOWER, format!("{:.0} keV", fit.lower))
            .cell(COL_UPPER, format!("{:.0} keV", fit.upper))
            .cell(
                COL_PEAK_CENTER,
                format!("{:.2} ± {:.2} keV", fit.mu(), fit.mu_err()),
            )
            .cell(
                COL_FWHM,
                format!("{:.2} ± {:.2} keV", fit.fwhm(), fit.fwhm_err()),
            )
            .cell(COL_PEAK_AREA, peak_area)
            .cell(COL_ROI_COUNTS, roi_counts)
            .cell(COL_N_COUNTS, n_str)
            .cell(COL_B_COUNTS, b_str)
            .cell(COL_PHOTOFRACTION, pf_str)
            .cell(COL_NUCLIDE, nuc_name)
            .cell(COL_PHOTO_PEAK, photo_peak)
            .cell(COL_PEAK_DIFF, diff_str)
    } else {
        base.cell(COL_LOWER, format!("{:.0} keV", roi.roi_bound.0))
            .cell(COL_UPPER, format!("{:.0} keV", roi.roi_bound.1))
            .cell(COL_PEAK_CENTER, "No Fit")
            .cell(COL_FWHM, MISSING_VALUE)
            .cell(COL_PEAK_AREA, MISSING_VALUE)
            .cell(COL_ROI_COUNTS, roi_counts)
            .cell(COL_N_COUNTS, MISSING_VALUE)
            .cell(COL_B_COUNTS, MISSING_VALUE)
            .cell(COL_PHOTOFRACTION, pf_str)
            .cell(COL_NUCLIDE, MISSING_VALUE)
            .cell(COL_PHOTO_PEAK, MISSING_VALUE)
            .cell(COL_PEAK_DIFF, MISSING_VALUE)
    }
}

/// One `(spectrum name, shown in plot, total foreground counts, ROI)` entry per table row,
/// ordered by ROI tag then spectrum name, honouring ROI ownership. Shared by the table and CSV export.
fn roi_rows<'a>(
    spectrum_manager: &'a SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
) -> Vec<(&'a str, bool, f64, &'a luracs_domain::Roi)> {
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
            let total_counts: f64 = spec
                .foreground
                .as_ref()
                .map_or(0.0, |fg| fg.y_axis.iter().copied().sum());
            rows.push((spec_name.as_str(), spec.show_in_plot, total_counts, roi));
        }
    }
    rows
}

fn sort_roi_rows(
    rows: &mut [(&str, bool, f64, &luracs_domain::Roi)],
    sort: &ColumnSort,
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

    sort_rows(rows, Some(sort), |(sa, _, ta, ra), (sb, _, tb, rb), col| {
        let ord = match col {
            c if *c == COL_ROI => cmp_str_ci(&ra.alias, &rb.alias, SortDir::Asc),
            c if *c == COL_SPECTRUM => cmp_str_ci(sa, sb, SortDir::Asc),
            c if *c == COL_LOWER => {
                cmp_opt_f64(Some(ra.roi_bound.0), Some(rb.roi_bound.0), SortDir::Asc)
            }
            c if *c == COL_UPPER => {
                cmp_opt_f64(Some(ra.roi_bound.1), Some(rb.roi_bound.1), SortDir::Asc)
            }
            c if *c == COL_PEAK_CENTER => cmp_opt_f64(
                ra.get_count_data(CountField::Mu, false),
                rb.get_count_data(CountField::Mu, false),
                SortDir::Asc,
            ),
            c if *c == COL_FWHM => cmp_opt_f64(
                ra.get_count_data(CountField::Fwhm, false),
                rb.get_count_data(CountField::Fwhm, false),
                SortDir::Asc,
            ),
            c if *c == COL_PEAK_AREA => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::PeakArea, false)),
                scale(rb, rb.get_count_data(CountField::PeakArea, false)),
                SortDir::Asc,
            ),
            c if *c == COL_ROI_COUNTS => cmp_opt_f64(
                scale(ra, Some(ra.roi_counts)),
                scale(rb, Some(rb.roi_counts)),
                SortDir::Asc,
            ),
            c if *c == COL_N_COUNTS => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::N, false)),
                scale(rb, rb.get_count_data(CountField::N, false)),
                SortDir::Asc,
            ),
            c if *c == COL_B_COUNTS => cmp_opt_f64(
                scale(ra, ra.get_count_data(CountField::B, false)),
                scale(rb, rb.get_count_data(CountField::B, false)),
                SortDir::Asc,
            ),
            c if *c == COL_PHOTOFRACTION => cmp_opt_f64(
                photofraction_pct(ra, *ta),
                photofraction_pct(rb, *tb),
                SortDir::Asc,
            ),
            c if *c == COL_NUCLIDE => {
                cmp_str_ci(&nuclide_name(ra), &nuclide_name(rb), SortDir::Asc)
            }
            c if *c == COL_PHOTO_PEAK => cmp_opt_f64(photo_peak(ra), photo_peak(rb), SortDir::Asc),
            c if *c == COL_PEAK_DIFF => cmp_opt_f64(peak_diff(ra), peak_diff(rb), SortDir::Asc),
            _ => std::cmp::Ordering::Equal,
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
        sort_roi_rows(&mut rows, &self.sort, self.cps);
        let result = luracs_io::csv_export::rois_with_spectrum(
            rows.iter().map(|(spec, _, _, roi)| (*spec, *roi)),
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

    /// Returns `true` while a local modal (ROI Info or Save Reference ROIs) is open.
    #[must_use]
    pub const fn is_modal_open(&self) -> bool {
        self.info_open || self.save_ref_rois_open
    }

    /// Creates a new spectrum ROIs tab sorted by lower energy bound ascending.
    pub const fn new() -> Self {
        Self {
            cps: false,
            sort: ColumnSort::ascending(COL_LOWER),
            selected_row: None,
            info_open: false,
            info_selected_tag: String::new(),
            save_ref_rois_open: false,
            save_ref_rois_name: String::new(),
            export_slot: PendingFileSlot::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }

    /// Renders the ROI toolbar, sortable table, and optional ROI Info / Save Reference ROIs modals.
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
        ui.add_enabled_ui(!self.is_modal_open(), |ui| {
            self.render_toolbar(ui, spectrum_manager, roi_manager, modal_stack);
            craft_ui_widgets::display::Divider::horizontal().show(ui);
            self.render_roi_table(ui, spectrum_manager, roi_manager);
        });

        if self.info_open {
            self.render_info_dialog(ui, spectrum_manager, roi_manager);
        }
        if self.save_ref_rois_open {
            self.render_save_ref_rois_dialog(ui, roi_manager);
        }
    }

    fn render_save_ref_rois_dialog(
        &mut self,
        ui: &mut egui::Ui,
        roi_manager: &luracs_core::RoiManager,
    ) {
        let count = roi_manager.registry().len();
        let can_save = !self.save_ref_rois_name.trim().is_empty() && count > 0;
        let outcome = ModalShell::new("save_ref_rois_modal", "Save Reference ROIs")
            .max_width(400.0)
            .primary_label("Save")
            .show(ui, |ui| {
                Text::new(format!(
                    "Save {count} ROI reference(s) to the Data Library without evaluation data, fits, or counts."
                ))
                .shade(Shade::Muted)
                .show(ui);
                ui.add_space(6.0);
                TextField::new("Reference ROI Name", Bind::bound(&mut self.save_ref_rois_name))
                    .placeholder("e.g. calibration_refs")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });

        match outcome {
            ModalOutcome::Confirmed if can_save => {
                let name = self.save_ref_rois_name.trim().to_owned();
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::SaveRoisToLibrary {
                        name,
                        owner_spectrum: None,
                    });
                self.save_ref_rois_open = false;
                self.save_ref_rois_name.clear();
            }
            ModalOutcome::Cancelled => {
                self.save_ref_rois_open = false;
            }
            _ => {}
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
                    luracs_egui_kit::widgets::CraftSelect::pairs(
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

                craft_ui_widgets::display::Divider::horizontal().show(ui);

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
            crate::render_empty_table(ui, "No ROIs.");
            return;
        }
        sort_roi_rows(&mut rows, &self.sort, self.cps);

        let mut selection = roi_manager
            .selected_roi()
            .and_then(|tag| {
                self.selected_row
                    .as_ref()
                    .filter(|(spec, sel_tag)| {
                        sel_tag == tag
                            && rows
                                .iter()
                                .any(|(s, _, _, r)| *s == spec.as_str() && r.tag == tag)
                    })
                    .cloned()
                    .or_else(|| {
                        rows.iter()
                            .find(|(_, _, _, roi)| roi.tag == tag)
                            .map(|(spec, _, _, roi)| ((*spec).to_owned(), roi.tag.clone()))
                    })
            })
            .map_or_else(Selection::default, Selection::single);

        let cps = self.cps;
        let source = RoiTableSource(&rows);
        let out = Table::<RoiRowKey>::new("Spectrum ROIs", roi_table_columns())
            .select(SelectMode::Single)
            .striped(true)
            .sort(Some(self.sort.clone()))
            .empty("No ROIs.")
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &source, &mut |_key, icx| {
                let row_state = icx.row.clone();
                if let Some((spec_name, show_in_plot, total_counts, roi)) = rows.get(icx.at) {
                    build_roi_list_row(
                        spec_name,
                        *show_in_plot,
                        *total_counts,
                        roi,
                        cps,
                        icx.cells(),
                        row_state,
                    )
                } else {
                    ListRow::new("").cells(icx.cells()).state(row_state)
                }
            });

        let mut clicked_roi: Option<RoiRowKey> = None;
        for event in out.events {
            match event {
                CollectionEvent::Column(ColumnEvent::Sort {
                    key, descending, ..
                }) => {
                    self.sort = ColumnSort::new(key, descending);
                }
                CollectionEvent::Selection {
                    change: SelectionChange::Set(keys),
                    ..
                } => {
                    if let Some(key) = keys.into_iter().next() {
                        clicked_roi = Some(key);
                    }
                }
                CollectionEvent::Selection {
                    change: SelectionChange::Toggle(key),
                    ..
                }
                | CollectionEvent::Picked { key, .. } => {
                    clicked_roi = Some(key);
                }
                _ => {}
            }
        }

        if let Some((spectrum, roi_tag)) = clicked_roi {
            self.selected_row = Some((spectrum.clone(), roi_tag.clone()));
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SelectRoi(Some(roi_tag.clone())));
            self.gui_actions.push(luracs_egui_kit::GuiAction::SetSelection(
                luracs_egui_kit::SelectionContext::Roi { spectrum, roi_tag },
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
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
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
                    let has_rois = !roi_manager.registry().is_empty();
                    if Button::new("Save Reference ROIs")
                        .variant(Variant::SECONDARY)
                        .enabled(has_rois)
                        .tooltip("Save ROI definitions to the Data Library without fits or counts")
                        .show(ui)
                        .clicked()
                    {
                        self.save_ref_rois_open = true;
                        if self.save_ref_rois_name.trim().is_empty() {
                            self.save_ref_rois_name = "reference_rois".to_owned();
                        }
                    }
                    let has_rows = !roi_rows(spectrum_manager, roi_manager).is_empty();
                    if Button::new("Export to CSV")
                        .variant(Variant::SECONDARY)
                        .enabled(has_rows)
                        .show(ui)
                        .clicked()
                    {
                        let dlg = luracs_egui_kit::FileDialog::save()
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

        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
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
        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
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
                        if let luracs_egui_kit::GuiAction::Command(cmd) = ev {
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

    #[test]
    fn spectrum_rois_table_empty_single_sorted_and_selected() {
        let dir = std::env::temp_dir().join("luracs_test_spec_rois_table_states");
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
        let rm = luracs_core::RoiManager::new();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(900.0, 360.0))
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

        // 0 rows
        harness.run();
        assert!(harness.query_by_label("No ROIs.").is_some());

        // 1 row
        {
            let (_, sm, rm, _) = harness.state_mut();
            let fg = SpectrumData {
                y_axis: Array1::from_vec(vec![15.0; 100]),
                channels: 100,
                total_counts: 1500,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            };
            sm.create_spectrum("Spec1", 100, None, false).unwrap();
            sm.set_foreground_spectrum("Spec1", ForegroundInput::Raw(fg))
                .unwrap();

            let mut r1 = NewRoi::new(50.0, 70.0);
            r1.alias = Some("Zeta".into());
            let t1 = rm.add_roi(r1);
            rm.on_roi_change(&mut sm.spectrum_registry, &t1, false, false);
        }
        harness.run();
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::ListItem, "Zeta")
                .is_some()
        );

        // Multiple rows + sort + selection
        {
            let (_, sm, rm, _) = harness.state_mut();
            let mut r2 = NewRoi::new(10.0, 25.0);
            r2.alias = Some("Alpha".into());
            let t2 = rm.add_roi(r2);
            rm.on_roi_change(&mut sm.spectrum_registry, &t2, false, false);
        }
        harness.run();
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::ListItem, "Alpha")
                .is_some()
        );

        // Click ROI header to sort by ROI name
        harness
            .get_by_role_and_label(egui::accesskit::Role::ColumnHeader, "ROI")
            .click();
        harness.run();
        assert_eq!(harness.state().0.sort.key, COL_ROI);
        assert!(!harness.state().0.sort.descending);

        // Click Alpha row -> queues SelectRoi + SetSelection
        harness
            .get_by_role_and_label(egui::accesskit::Role::ListItem, "Alpha")
            .click();
        harness.run();
        let actions = harness.state_mut().0.gui_actions.drain();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, luracs_egui_kit::GuiAction::SetSelection(_))),
            "clicking a table row must queue SetSelection"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn roi_table_columns_are_resizable_content_and_left_aligned() {
        for col in roi_table_columns() {
            assert_eq!(
                col.align,
                ColumnAlign::Start,
                "column {:?} must be left-aligned",
                col.key
            );
            if col.resizable {
                assert!(
                    matches!(col.width, ColumnWidth::Content | ColumnWidth::Fill { .. }),
                    "resizable column {:?} must use Content or Fill width so Craft honors drag-resizing",
                    col.key
                );
            }
        }
    }
}
