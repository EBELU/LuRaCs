//! Intrinsic efficiency calibration panel computing per-peak efficiencies from
//! reference calibration sources and fitting a 4-parameter efficiency curve.

mod python_iso_datetime {
    use jiff::ZonedDateTime;
    use luracs_domain::datetime;
    use serde::{Deserialize as _, Deserializer, Serializer};

    use super::parse_datetime_local;

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<ZonedDateTime, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        parse_datetime_local(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid ISO-8601 datetime: {raw:?}")))
    }

    /// Written as RFC 3339 with a numeric offset (Python `datetime.fromisoformat` compatible).
    pub(super) fn serialize<S>(dt: &ZonedDateTime, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&datetime::to_rfc3339(dt))
    }
}

use std::collections::{BTreeMap, HashSet};
use std::f64::consts::PI;
use std::fmt;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::kinetics::{decay_activity_uncertain, integrated_decays_uncertain};
use iridium::{ActivityUnit, NuclideId, TimeUnit, Uncertain};
use jiff::{SignedDuration, ZonedDateTime};
use luracs_core::{
    ConfidenceBand, IoManager, PSplineEfficiencyFit, SpectrumManager,
    fit_efficiency_curve_with_band, fit_efficiency_pspline, fit_efficiency_pspline_auto,
};
use luracs_domain::{CountField, Roi, datetime};
use luracs_egui_kit::chrome::{StatusLevel, StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt as _;
use luracs_egui_kit::widgets::apply_default_y_margins;
use luracs_egui_kit::widgets::form_grid::{
    MISSING_VALUE, data_table, form_grid, select_all_checkbox,
};
use luracs_egui_kit::widgets::table_sort::{SortDir, SortState, cmp_opt_f64, cmp_str_ci};
use luracs_numerics::EfficiencySignature;
use luracs_numerics::calibration::physics_models::efficiency::lookup as lookup_efficiency;
use rsplot::{Marker, Plot1D, YAxis};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffPeakCol {
    Counts,
    Energy,
    Nuclide,
    Roi,
    Source,
    Spectrum,
    Yield,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct EfficiencySource {
    #[serde(with = "python_iso_datetime")]
    calibration_time: ZonedDateTime,
    distance_cm: f64,
    distance_uncert_cm: f64,
    half_life_s: f64,
    manual_solid_angle: bool,
    measurement_decay_compensate: bool,
    #[serde(with = "python_iso_datetime")]
    measurement_end: ZonedDateTime,
    #[serde(with = "python_iso_datetime")]
    measurement_start: ZonedDateTime,
    name: String,
    nuclide: String,
    #[serde(rename = "ref_activity_Bq")]
    ref_activity_bq: f64,
    #[serde(rename = "ref_activity_uncert_Bq")]
    ref_activity_uncert_bq: f64,
    solid_angle: f64,
    solid_angle_uncert: f64,
    spectrum: String,
}

/// Dockable panel for managing calibration sources, computing per-peak
/// intrinsic efficiencies, and fitting an instrument efficiency curve.
pub struct EfficiencyWindow {
    detector_area_cm2: f64,
    detector_area_unc_cm2: f64,
    draft: Option<SourceUiDraft>,
    efficiencies: Vec<(f64, f64)>,
    energies: Vec<f64>,
    export_slot: luracs_egui_kit::PendingFileSlot<Option<std::path::PathBuf>>,
    fit_band: Option<ConfidenceBand>,
    fit_params: Vec<f64>,
    fit_uncerts: Vec<f64>,
    /// Outbound UI actions and core commands queued when assigning efficiency curves.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    import_slot: luracs_egui_kit::PendingFileSlot<Option<std::path::PathBuf>>,
    #[doc(hidden)]
    pub last_controls_rect: egui::Rect,
    #[doc(hidden)]
    pub last_plot_rect: egui::Rect,
    needs_init: bool,
    /// Per-row source assignment (`peak.tag -> index into self.sources`).
    peak_sources: BTreeMap<String, usize>,
    plot: Option<Plot1D>,
    prediction_band: Option<ConfidenceBand>,
    pspline_fit: Option<PSplineEfficiencyFit>,
    robust_uncerts: Vec<f64>,
    selected_instrument: String,
    selected_peaks: HashSet<String>,
    selected_source: Option<usize>,
    sort: SortState<EffPeakCol>,
    source_num: usize,
    sources: Vec<EfficiencySource>,
    status_level: StatusLevel,
    status_msg: String,
    use_pspline: bool,
    weighted_fit: bool,
}

#[derive(Debug, Clone)]
struct PeakRow {
    display_cps: Option<f64>,
    energy_kev: f64,
    has_emission: bool,
    has_fit: bool,
    net_cps: Option<f64>,
    net_cps_uncert: f64,
    nuclide: String,
    roi_alias: String,
    spectrum: String,
    tag: String,
    yield_frac: f64,
    yield_uncert: f64,
}

#[derive(Debug, Clone)]
struct SourceUiDraft {
    activity_uncert: f64,
    activity_unit: ActivityUnit,
    activity_val: f64,
    calibration_str: String,
    distance_cm: f64,
    distance_uncert_cm: f64,
    half_life_unit: TimeUnit,
    half_life_val: f64,
    manual_solid_angle: bool,
    meas_end_str: String,
    meas_start_str: String,
    measurement_decay_compensate: bool,
    name: String,
    nuclide: String,
    solid_angle: f64,
    solid_angle_uncert: f64,
    spectrum: String,
}

impl Default for EfficiencySource {
    fn default() -> Self {
        let now = datetime::now();
        Self {
            name: "Unused".to_owned(),
            nuclide: "Other".to_owned(),
            spectrum: "None".to_owned(),
            half_life_s: 0.0_f64,
            ref_activity_bq: 0.0_f64,
            ref_activity_uncert_bq: 0.0_f64,
            calibration_time: now.clone(),
            measurement_start: now.clone(),
            measurement_end: now,
            distance_cm: 0.0_f64,
            distance_uncert_cm: 0.0_f64,
            solid_angle: 0.0_f64,
            solid_angle_uncert: 0.0_f64,
            measurement_decay_compensate: true,
            manual_solid_angle: false,
        }
    }
}

impl EfficiencySource {
    fn display_label(&self) -> String {
        if self.nuclide == "Other" || self.nuclide.is_empty() {
            self.name.clone()
        } else {
            format!("{} - [{}]", self.name, self.nuclide)
        }
    }
}

impl EfficiencyWindow {
    fn add_source(
        &mut self,
        source: Option<EfficiencySource>,
        spectrum_manager: &SpectrumManager,
    ) -> usize {
        self.sync_draft_to_selected();
        let name = format!("Source {}", self.source_num);
        self.source_num = self.source_num.saturating_add(1);

        let mut new_source = match source {
            Some(mut src) => {
                src.name = name;
                src
            }
            None => EfficiencySource {
                name,
                ..EfficiencySource::default()
            },
        };

        if new_source.half_life_s <= 0.0_f64
            && new_source.nuclide != "Other"
            && let Some(nuc) = spectrum_manager
                .nuclide_library
                .get_nuclide_by_name(&new_source.nuclide)
        {
            let half_life = nuc.half_life_s().value;
            if half_life.is_finite() && half_life > 0.0_f64 {
                new_source.half_life_s = half_life;
            }
        }

        let mut draft = SourceUiDraft::from_source(&new_source);
        draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
        new_source = draft.to_source(&new_source);

        self.sources.push(new_source);
        let idx = self.sources.len().saturating_sub(1);
        self.selected_source = Some(idx);
        self.draft = Some(draft);
        idx
    }

    fn assign_to_instruments(&mut self, io_manager: &IoManager, include_all_of_model: bool) {
        if self.fit_params.len() != 4 {
            self.set_status(
                StatusLevel::Warning,
                "Calculate a valid 4-parameter fit first.",
            );
            return;
        }
        let params: Vec<(f64, f64)> = self
            .fit_params
            .iter()
            .copied()
            .zip(
                self.fit_uncerts
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(0.0_f64)),
            )
            .collect();

        let target_key = self.selected_instrument.clone();
        let count = crate::resolution::count_matching_instruments(
            io_manager,
            &target_key,
            include_all_of_model,
        );
        if count > 0 {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetInstrumentEfficiency {
                    instrument_name: target_key,
                    include_all_of_model,
                    params,
                    energies: self.energies.clone(),
                    efficiencies: self.efficiencies.clone(),
                });
        }
        let level = if count == 0 {
            StatusLevel::Warning
        } else {
            StatusLevel::Info
        };
        self.set_status(
            level,
            format!("Assigned efficiency curve to {count} instrument(s)."),
        );
    }

    /// Creates one `EfficiencySource` per `(spectrum, parent_nuclide)` found
    /// across loaded ROIs (when present in `NuclideLibrary`) and assigns
    /// matching peak rows' source selectors.
    fn auto_assign_sources(&mut self, spectrum_manager: &SpectrumManager, peaks: &[PeakRow]) {
        if spectrum_manager.spectrum_registry.len() == self.sources.len()
            && !self.sources.is_empty()
        {
            return;
        }

        let mut spec_names: Vec<String> =
            spectrum_manager.spectrum_registry.keys().cloned().collect();
        spec_names.sort();

        for spect_name in spec_names {
            let Some(spec) = spectrum_manager.spectrum_registry.get(&spect_name) else {
                continue;
            };
            let mut roi_tags: Vec<&String> = spec.rois.keys().collect();
            roi_tags.sort();
            let mut found_nuclides: Vec<String> = Vec::new();
            for tag in roi_tags {
                if let Some(roi) = spec.rois.get(tag)
                    && let Some(em) = &roi.emission
                    && let Some(parent) = em.parent_nuclide
                {
                    let name = parent.to_name();
                    if !found_nuclides.contains(&name) {
                        found_nuclides.push(name);
                    }
                }
            }
            found_nuclides.sort();

            for nuc_name in found_nuclides {
                let Some(nuclide) = spectrum_manager
                    .nuclide_library
                    .get_nuclide_by_name(&nuc_name)
                else {
                    continue;
                };

                let existing_idx = self.sources.iter().position(|src| {
                    src.spectrum == spect_name && nuclides_match(&src.nuclide, &nuc_name)
                });

                let src_idx = existing_idx.unwrap_or_else(|| {
                    let mut src = EfficiencySource {
                        nuclide: nuc_name.clone(),
                        spectrum: spect_name.clone(),
                        half_life_s: nuclide.half_life_s().value,
                        ..EfficiencySource::default()
                    };
                    let mut draft = SourceUiDraft::from_source(&src);
                    draft.apply_spectrum_timestamps(spectrum_manager);
                    src = draft.to_source(&src);
                    self.add_source(Some(src), spectrum_manager)
                });

                for row in peaks {
                    if row.has_emission
                        && row.spectrum == spect_name
                        && nuclides_match(&row.nuclide, &nuc_name)
                    {
                        self.peak_sources.insert(row.tag.clone(), src_idx);
                    }
                }
            }
        }
    }

    fn calculate(&mut self, peaks: &[PeakRow]) {
        self.sync_draft_to_selected();
        self.recompute_all_auto_solid_angles();
        self.energies.clear();
        self.efficiencies.clear();
        self.fit_params.clear();
        self.fit_uncerts.clear();

        let first_skip = self.collect_efficiency_points(peaks);
        if self.efficiencies.len() < 4 {
            let msg = first_skip.map_or_else(
                || {
                    format!(
                        "Calculated {} points (need >= 4 points to fit exp_polynomial).",
                        self.efficiencies.len()
                    )
                },
                |reason| {
                    format!(
                        "Calculated {} points (need >= 4 points to fit exp_polynomial; skipped: {reason}).",
                        self.efficiencies.len()
                    )
                },
            );
            self.set_status(StatusLevel::Warning, msg);
            self.rebuild_plot();
            return;
        }

        let ydata: Vec<f64> = self.efficiencies.iter().map(|(eff, _)| *eff).collect();
        let sigmas: Vec<f64> = self.efficiencies.iter().map(|(_, sigma)| *sigma).collect();
        let max_e = self.energies.iter().copied().fold(100.0_f64, f64::max);
        let n_curve = 1000_u16;
        let e_hi = max_e + 500.0_f64;
        let xs: Vec<f64> = (0_u16..n_curve)
            .map(|idx| 25.0_f64 + f64::from(idx) * (e_hi - 25.0_f64) / f64::from(n_curve - 1_u16))
            .collect();

        if self.use_pspline {
            self.fit_pspline_efficiency(&xs, &ydata, &sigmas);
        } else {
            self.fit_exppoly_efficiency(&xs, &ydata, &sigmas);
        }
        self.rebuild_plot();
    }

    fn collect_efficiency_points(&mut self, peaks: &[PeakRow]) -> Option<String> {
        let mut first_skip: Option<String> = None;
        for row in peaks {
            if !self.selected_peaks.contains(&row.tag) || !row.is_selectable() {
                continue;
            }
            let Some(src) = self.resolve_source_for_peak(row) else {
                first_skip.get_or_insert_with(|| {
                    format!("no matching source for {} ({})", row.roi_alias, row.nuclide)
                });
                continue;
            };
            let Some(cps) = row.net_cps else {
                first_skip.get_or_insert_with(|| format!("{}: missing net CPS", row.roi_alias));
                continue;
            };
            match compute_point_efficiency(
                src,
                self.detector_area_cm2,
                self.detector_area_unc_cm2,
                cps,
                row.net_cps_uncert,
                row.yield_frac,
                row.yield_uncert,
            ) {
                Ok((eff, unc)) if eff.is_finite() && eff > 0.0_f64 => {
                    self.energies.push(row.energy_kev);
                    self.efficiencies.push((eff, unc.max(1e-12_f64)));
                }
                Ok(_) => {
                    first_skip.get_or_insert_with(|| {
                        format!("non-positive efficiency for {}", row.roi_alias)
                    });
                }
                Err(err) => {
                    first_skip.get_or_insert_with(|| format!("{}: {err}", row.roi_alias));
                }
            }
        }
        first_skip
    }

    fn collect_peaks(spectrum_manager: &SpectrumManager) -> Vec<PeakRow> {
        let mut spec_names: Vec<&String> = spectrum_manager.spectrum_registry.keys().collect();
        spec_names.sort();

        let mut out = Vec::new();
        for spec_name in spec_names {
            let Some(spec) = spectrum_manager.spectrum_registry.get(spec_name) else {
                continue;
            };
            let mut roi_tags: Vec<&String> = spec.rois.keys().collect();
            roi_tags.sort();
            for tag in roi_tags {
                if let Some(roi) = spec.rois.get(tag) {
                    out.push(peak_row_from_roi(spec_name, roi));
                }
            }
        }
        out.sort_by(|lhs, rhs| {
            lhs.spectrum
                .cmp(&rhs.spectrum)
                .then_with(|| lhs.energy_kev.total_cmp(&rhs.energy_kev))
                .then_with(|| lhs.tag.cmp(&rhs.tag))
        });
        out
    }

    fn export_sources_json(&mut self, path: &std::path::Path) {
        self.sync_draft_to_selected();
        if self.sources.is_empty() {
            self.set_status(StatusLevel::Warning, "No sources to export.");
            return;
        }
        match serde_json::to_string_pretty(&self.sources)
            .map_err(|err| err.to_string())
            .and_then(|json| std::fs::write(path, json).map_err(|err| err.to_string()))
        {
            Ok(()) => {
                tracing::info!(path = %path.display(), count = self.sources.len(), "Saved efficiency sources");
                self.set_status(StatusLevel::Info, format!("Saved {}", path.display()));
            }
            Err(err) => {
                tracing::error!(path = %path.display(), error = %err, "Failed to save efficiency sources");
                self.set_status(StatusLevel::Error, format!("Save failed: {err}"));
            }
        }
    }

    fn fit_exppoly_efficiency(&mut self, xs: &[f64], ydata: &[f64], sigmas: &[f64]) {
        self.pspline_fit = None;
        let fit_res = fit_efficiency_curve_with_band(
            EfficiencySignature::ExpPoly,
            &self.energies,
            ydata,
            self.weighted_fit.then_some(sigmas),
            Some(xs),
            0.95_f64,
        );
        match fit_res {
            Ok(res) => {
                self.fit_params = res.params;
                self.fit_uncerts = res.param_errs;
                self.robust_uncerts = res.robust_param_errs;
                self.fit_band = res.confidence_band;
                self.prediction_band = res.prediction_band;
                self.set_status(
                    StatusLevel::Info,
                    format!(
                        "Fitted {} points (chi2 = {:.4}).",
                        self.efficiencies.len(),
                        res.chisq
                    ),
                );
                tracing::info!(
                    points = self.efficiencies.len(),
                    weighted = self.weighted_fit,
                    chisq = res.chisq,
                    params = ?self.fit_params,
                    uncertainties = ?self.fit_uncerts,
                    hc3_uncertainties = ?self.robust_uncerts,
                    "Efficiency curve fitted"
                );
            }
            Err(err) => {
                self.fit_band = None;
                self.prediction_band = None;
                tracing::warn!(error = ?err, points = self.efficiencies.len(), "Efficiency fit failed");
                self.set_status(
                    StatusLevel::Error,
                    format!("Efficiency fit failed: {err:?}"),
                );
            }
        }
    }

    fn fit_pspline_efficiency(&mut self, xs: &[f64], ydata: &[f64], sigmas: &[f64]) {
        self.fit_params.clear();
        self.fit_uncerts.clear();
        self.robust_uncerts.clear();
        self.prediction_band = None;
        let sig_opt = self.weighted_fit.then_some(sigmas);
        let ps_res = fit_efficiency_pspline_auto(&self.energies, ydata, sig_opt, xs, 10, 0.95_f64)
            .or_else(|_| {
                fit_efficiency_pspline(&self.energies, ydata, sig_opt, xs, 10, 2.0_f64, 0.95_f64)
            });
        match ps_res {
            Ok(ps) => {
                self.fit_band.clone_from(&ps.confidence_band);
                let edf = ps.effective_dof;
                let chisq = ps.chisq;
                let lam_opt = ps.smoothing_lambda;
                self.pspline_fit = Some(ps);
                let msg = match lam_opt {
                    Some(lam) => format!(
                        "Fitted REML P-spline to {} points (chi2 = {:.4}, EDF = {:.2}, lambda = {:.3e}).",
                        self.efficiencies.len(),
                        chisq,
                        edf,
                        lam
                    ),
                    None => format!(
                        "Fitted P-spline to {} points (chi2 = {:.4}, EDF = {:.2}).",
                        self.efficiencies.len(),
                        chisq,
                        edf
                    ),
                };
                self.set_status(StatusLevel::Info, msg);
            }
            Err(err) => {
                self.pspline_fit = None;
                self.fit_band = None;
                tracing::warn!(error = ?err, points = self.efficiencies.len(), "P-spline efficiency fit failed");
                self.set_status(StatusLevel::Error, format!("P-spline fit failed: {err:?}"));
            }
        }
    }

    fn import_sources_json(&mut self, path: &std::path::Path, spectrum_manager: &SpectrumManager) {
        match std::fs::read_to_string(path)
            .map_err(|err| err.to_string())
            .and_then(|json| {
                serde_json::from_str::<Vec<EfficiencySource>>(&json).map_err(|err| err.to_string())
            }) {
            Ok(loaded) if !loaded.is_empty() => {
                let count = loaded.len();
                for src in loaded {
                    self.add_source(Some(src), spectrum_manager);
                }
                tracing::info!(path = %path.display(), count, "Loaded efficiency sources");
                self.set_status(
                    StatusLevel::Info,
                    format!("Loaded {count} source(s) from {}", path.display()),
                );
            }
            Ok(_) => self.set_status(StatusLevel::Warning, "JSON contained no sources."),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to load efficiency sources");
                self.set_status(StatusLevel::Error, format!("Load failed: {err}"));
            }
        }
    }

    fn init_on_open(
        &mut self,
        spectrum_manager: &SpectrumManager,
        peaks: &[PeakRow],
        generic_instruments: &[String],
        unique_instruments: &[String],
    ) {
        // Default-check all peaks with both a fit and an emission.
        self.selected_peaks.clear();
        for row in peaks {
            if row.is_selectable() {
                self.selected_peaks.insert(row.tag.clone());
            }
        }

        // Auto-select instrument from loaded spectra.
        let mut spec_names: Vec<&String> = spectrum_manager.spectrum_registry.keys().collect();
        spec_names.sort();
        for spec_name in spec_names {
            if let Some(spec) = spectrum_manager.spectrum_registry.get(spec_name)
                && let Some(instr) = &spec.instrument
                && (unique_instruments.contains(&instr.name)
                    || generic_instruments.contains(&instr.name))
            {
                self.selected_instrument.clone_from(&instr.name);
            }
        }
        if self.selected_instrument.is_empty()
            && let Some(first) = generic_instruments
                .first()
                .or_else(|| unique_instruments.first())
        {
            self.selected_instrument.clone_from(first);
        }

        self.auto_assign_sources(spectrum_manager, peaks);
    }

    /// Returns whether the efficiency window still needs initial instrument/spectrum setup.
    #[doc(hidden)]
    #[must_use]
    pub const fn needs_init_for_test(&self) -> bool {
        self.needs_init
    }

    /// Creates a new efficiency calibration panel with an optional GPU-backed plot.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, 0x3001);
            apply_default_y_margins(&mut plot);
            plot.set_graph_x_label("Energy [keV]");
            plot.set_graph_y_label("Intrinsic Efficiency", YAxis::Left);
            plot
        });
        Self::with_plot(plot)
    }

    /// Marks the panel to re-initialize default peak selections and sources on next render.
    pub const fn open(&mut self) {
        self.needs_init = true;
    }

    /// Polls asynchronous JSON import/export file dialogs and updates sources or status.
    pub fn poll_json_dialogs(&mut self, spectrum_manager: &SpectrumManager) {
        if let Some(Some(path)) = self.import_slot.take_ready() {
            self.import_sources_json(&path, spectrum_manager);
        }
        if let Some(Some(path)) = self.export_slot.take_ready() {
            self.export_sources_json(&path);
        }
    }

    fn rebuild_plot(&mut self) {
        let Some(plot) = &mut self.plot else {
            return;
        };
        plot.clear();
        if self.energies.is_empty() {
            return;
        }
        let ys: Vec<f64> = self.efficiencies.iter().map(|(eff, _)| *eff).collect();
        let max_e = self.energies.iter().copied().fold(100.0_f64, f64::max);

        for (&x_val, &y_val) in self.energies.iter().zip(ys.iter()) {
            let mut marker = Marker::point(x_val, y_val);
            marker.color = Color32::from_rgb(43, 158, 224);
            plot.add_marker_data(&marker);
        }

        if let Some(ps) = &self.pspline_fit {
            plot.add_curve(
                &ps.eval_energies,
                &ps.eval_efficiencies,
                Color32::from_rgb(230, 159, 0),
            );
            if let Some(band) = &self.fit_band {
                let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                plot.add_curve(&band.x, &band.lower, band_color);
                plot.add_curve(&band.x, &band.upper, band_color);
            }
        } else if self.fit_params.len() == 4 {
            let eval_fn = lookup_efficiency(EfficiencySignature::ExpPoly);
            let n_curve = 1000_u16;
            let e_hi = max_e + 500.0_f64;
            let xs: Vec<f64> = (0_u16..n_curve)
                .map(|idx| {
                    25.0_f64 + f64::from(idx) * (e_hi - 25.0_f64) / f64::from(n_curve - 1_u16)
                })
                .collect();
            let fy: Vec<f64> = xs
                .iter()
                .map(|&energy| eval_fn(energy, &self.fit_params).unwrap_or(0.0_f64))
                .collect();
            plot.add_curve(&xs, &fy, Color32::from_rgb(230, 159, 0));
            if let Some(band) = &self.fit_band {
                let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                plot.add_curve(&band.x, &band.lower, band_color);
                plot.add_curve(&band.x, &band.upper, band_color);
            }
            if let Some(pband) = &self.prediction_band {
                let pband_color = Color32::from_rgba_unmultiplied(160, 210, 255, 65);
                plot.add_curve(&pband.x, &pband.lower, pband_color);
                plot.add_curve(&pband.x, &pband.upper, pband_color);
            }
        }
        plot.set_auto_reset_zoom(true);
    }

    fn recompute_all_auto_solid_angles(&mut self) {
        if let Some(draft) = &mut self.draft {
            draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
        }
        for src in &mut self.sources {
            if !src.manual_solid_angle
                && self.detector_area_cm2 > 0.0_f64
                && src.distance_cm > 0.0_f64
            {
                let (omega, omega_u) = compute_solid_angle(
                    self.detector_area_cm2,
                    self.detector_area_unc_cm2,
                    src.distance_cm,
                    src.distance_uncert_cm,
                );
                src.solid_angle = omega;
                src.solid_angle_uncert = omega_u;
            }
        }
    }

    fn remove_selected_source(&mut self) {
        let Some(idx) = self.selected_source else {
            return;
        };
        if idx >= self.sources.len() {
            return;
        }
        self.sources.remove(idx);

        // Remap or clear per-row source assignments referencing the removed index.
        self.peak_sources.retain(|_, val| *val != idx);
        for val in self.peak_sources.values_mut() {
            if *val > idx {
                *val = val.saturating_sub(1);
            }
        }

        if self.sources.is_empty() {
            self.selected_source = None;
            self.draft = None;
        } else {
            let next = idx.min(self.sources.len().saturating_sub(1));
            self.selected_source = Some(next);
            self.draft = self.sources.get(next).map(SourceUiDraft::from_source);
        }
    }

    /// Render the window body inside the central panel.
    fn render_body(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) {
        let peaks = Self::collect_peaks(spectrum_manager);
        let mut generic_instruments = io_manager.generic_instrument_library.get_instrument_names();
        generic_instruments.sort();
        let mut unique_instruments = io_manager.unique_instrument_library.get_instrument_names();
        unique_instruments.sort();

        if self.needs_init {
            self.needs_init = false;
            self.init_on_open(
                spectrum_manager,
                &peaks,
                &generic_instruments,
                &unique_instruments,
            );
        }

        self.sync_draft_to_selected();

        let mut nuclides = vec!["Other".to_owned()];
        nuclides.extend(spectrum_manager.nuclide_library.sorted_nuclide_names(false));
        let mut spec_keys: Vec<String> =
            spectrum_manager.spectrum_registry.keys().cloned().collect();
        spec_keys.sort();
        let spectra: Vec<String> = std::iter::once("None".to_owned())
            .chain(spec_keys)
            .collect();

        if self.selected_instrument.is_empty()
            && let Some(first) = generic_instruments
                .first()
                .or_else(|| unique_instruments.first())
        {
            self.selected_instrument.clone_from(first);
        }

        self.poll_json_dialogs(spectrum_manager);

        let win_cell = std::cell::RefCell::new(&mut *self);
        Split::vertical("efficiency_main_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.70,
                    min: 180.0,
                    max: None,
                },
                ScrollMode::Both,
                |pane_ui| {
                    let mut win = win_cell.borrow_mut();
                    win.last_controls_rect = pane_ui.clip_rect();
                    win.render_peaks_table(pane_ui, &peaks);
                    craft_ui_widgets::display::Divider::horizontal().show(pane_ui);
                    win.render_sources_toolbar(pane_ui);
                    win.render_sources_panel(pane_ui, spectrum_manager, &nuclides, &spectra);
                    craft_ui_widgets::display::Divider::horizontal().show(pane_ui);
                    win.render_instrument_and_calc(
                        pane_ui,
                        &generic_instruments,
                        &unique_instruments,
                        &peaks,
                    );
                },
            )
            .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::None, |pane_ui| {
                let mut win = win_cell.borrow_mut();
                win.last_plot_rect = pane_ui.max_rect();
                let plot_w = pane_ui.available_width().max(1.0);
                let plot_h = pane_ui.available_height().max(1.0);
                pane_ui.allocate_ui(egui::vec2(plot_w, plot_h), |alloc_ui| {
                    if let Some(plot) = &mut win.plot {
                        plot.show(alloc_ui);
                    } else {
                        alloc_ui.allocate_space(egui::vec2(plot_w, plot_h));
                    }
                });
            })
            .show(ui);
    }

    /// Renders the efficiency panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        allow_close: bool,
    ) -> bool {
        let mut close_requested = false;
        let mut do_assign_one = false;
        let mut do_assign_model = false;

        let status_text = self.status_msg.clone();
        let status = (!status_text.is_empty()).then_some(StatusMessage {
            level: self.status_level,
            text: &status_text,
        });

        egui::Panel::bottom(ui.make_persistent_id("efficiency_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                let metrics = UiMetrics::from_ui(ui);
                if let Some(status) = status {
                    render_status_strip(ui, status);
                    if !status.text.is_empty() {
                        ui.add_space(metrics.gap.y * 0.5);
                    }
                }
                render_footer_bar(
                    ui,
                    |_| {},
                    |ui| {
                        if allow_close
                            && Button::new("Close")
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                        {
                            close_requested = true;
                        }
                        if Button::new("Assign to Instrument Model")
                            .variant(Variant::SECONDARY)
                            .show(ui)
                            .response
                            .on_hover_text(
                                "Assign the calculation to all instruments of the same model as the selected instrument",
                            )
                            .clicked()
                        {
                            do_assign_model = true;
                        }
                        if Button::new("Assign to Selected Instrument")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .response
                            .on_hover_text("Assign the calculation to only the selected Instrument")
                            .clicked()
                        {
                            do_assign_one = true;
                        }
                    },
                );
            });

        let pad_sm = f32_to_i8_clamped(
            luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .size
                .pad_sm,
        );
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                self.render_body(ui, spectrum_manager, io_manager);
            });

        if do_assign_one {
            self.assign_to_instruments(io_manager, false);
        }
        if do_assign_model {
            self.assign_to_instruments(io_manager, true);
        }
        close_requested
    }

    fn render_instrument_and_calc(
        &mut self,
        ui: &mut egui::Ui,
        generic_instruments: &[String],
        unique_instruments: &[String],
        peaks: &[PeakRow],
    ) {
        let mut area_changed = false;
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5)
            .max(1.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Instrument:");
            let mut instr_entries: Vec<craft_ui_contract::contract::Entry<String>> =
                generic_instruments
                    .iter()
                    .map(|key| craft_ui_contract::contract::Entry::new(key.clone(), key.clone()))
                    .collect();
            if !generic_instruments.is_empty() && !unique_instruments.is_empty() {
                instr_entries.push(craft_ui_contract::contract::Entry::separator());
            }
            for key in unique_instruments {
                instr_entries.push(craft_ui_contract::contract::Entry::new(
                    key.clone(),
                    key.clone(),
                ));
            }
            luracs_egui_kit::widgets::CraftSelect::new(
                "eff_instr_combo",
                &mut self.selected_instrument,
                instr_entries,
            )
            .a11y_label("Instrument")
            .show(ui);
            ui.label("Detector area:");
            if luracs_egui_kit::widgets::NumberField::new(&mut self.detector_area_cm2)
                .id_salt("eff_detector_area")
                .range(0.0_f64..=1e12_f64)
                .speed(0.1)
                .suffix(" cm²")
                .width(120.0 * em)
                .show(ui)
                .changed()
            {
                area_changed = true;
            }
            if luracs_egui_kit::widgets::NumberField::new(&mut self.detector_area_unc_cm2)
                .id_salt("eff_detector_area_unc")
                .a11y_label("Detector area uncertainty (± cm²)")
                .range(0.0_f64..=1e12_f64)
                .speed(0.01)
                .prefix("± ")
                .suffix(" cm²")
                .width(130.0 * em)
                .show(ui)
                .changed()
            {
                area_changed = true;
            }
        });
        if area_changed {
            self.recompute_all_auto_solid_angles();
        }

        let mut do_calc = false;
        ui.horizontal(|ui| {
            if Button::new("Calculate")
                .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                .show(ui)
                .clicked()
            {
                do_calc = true;
            }
            Checkbox::new(Bind::bound(&mut self.weighted_fit))
                .label("Weighted Fit")
                .tooltip(
                    "Apply a 1/s² weight to each point where s is the \nstandard deviation during optimization",
                )
                .show(ui);
            Checkbox::new(Bind::bound(&mut self.use_pspline))
                .label("P-Spline")
                .tooltip(
                    "Fit an automatically REML-smoothed penalized cubic B-spline in log-log space (captures sharp low-energy knees)",
                )
                .show(ui);
        });
        if do_calc {
            self.calculate(peaks);
        }
    }

    fn render_peak_table_row(
        &mut self,
        ui: &mut egui::Ui,
        row: &PeakRow,
        source_labels: &[String],
    ) {
        let selectable = row.is_selectable();
        let mut checked = selectable && self.selected_peaks.contains(&row.tag);
        if Checkbox::new(Bind::bound(&mut checked))
            .enabled(selectable)
            .show(ui)
            .value()
            .is_some()
        {
            if checked {
                self.selected_peaks.insert(row.tag.clone());
            } else {
                self.selected_peaks.remove(&row.tag);
            }
        }

        let current_src_idx = self.peak_sources.get(&row.tag).copied().or({
            if source_labels.is_empty() {
                None
            } else {
                Some(0)
            }
        });
        let mut src_sel = current_src_idx;
        let resp = luracs_egui_kit::widgets::CraftSelect::pairs(
            ("eff_peak_src", &row.tag),
            &mut src_sel,
            source_labels
                .iter()
                .enumerate()
                .map(|(si, label)| (Some(si), label.as_str())),
        )
        .a11y_label("Source")
        .unlisted_label(MISSING_VALUE)
        .show(ui);
        if resp.changed()
            && let Some(si) = src_sel
        {
            self.peak_sources.insert(row.tag.clone(), si);
        }

        ui.label(&row.roi_alias);
        ui.label(&row.spectrum);
        if let Some(cps) = row.display_cps {
            ui.label(format!("{cps:.3} CPS"));
        } else {
            ui.label(MISSING_VALUE);
        }
        if row.has_fit && row.has_emission {
            ui.label(format!("{:.2} %", row.yield_frac * 100.0_f64));
            ui.label(format!("{:.2} keV", row.energy_kev));
            ui.label(&row.nuclide);
        } else {
            ui.label(MISSING_VALUE);
            ui.label(MISSING_VALUE);
            ui.label(MISSING_VALUE);
        }
        ui.end_row();
    }

    fn render_peaks_table(&mut self, ui: &mut egui::Ui, peaks: &[PeakRow]) {
        ui.label("Peaks:");
        let source_labels: Vec<String> = self
            .sources
            .iter()
            .map(EfficiencySource::display_label)
            .collect();

        let mut sorted: Vec<&PeakRow> = peaks.iter().collect();
        let sort = self.sort;
        let src_label_for = |row: &PeakRow| -> &str {
            let idx = self
                .peak_sources
                .get(&row.tag)
                .copied()
                .or_else(|| (!source_labels.is_empty()).then_some(0));
            idx.and_then(|src_idx| source_labels.get(src_idx))
                .map_or("", String::as_str)
        };
        sorted.sort_by(|lhs, rhs| {
            let ord = match sort.column {
                EffPeakCol::Source => cmp_str_ci(src_label_for(lhs), src_label_for(rhs), sort.dir),
                EffPeakCol::Roi => cmp_str_ci(&lhs.roi_alias, &rhs.roi_alias, sort.dir),
                EffPeakCol::Spectrum => cmp_str_ci(&lhs.spectrum, &rhs.spectrum, sort.dir),
                EffPeakCol::Counts => cmp_opt_f64(lhs.display_cps, rhs.display_cps, sort.dir),
                EffPeakCol::Yield => {
                    cmp_opt_f64(Some(lhs.yield_frac), Some(rhs.yield_frac), sort.dir)
                }
                EffPeakCol::Energy => {
                    cmp_opt_f64(Some(lhs.energy_kev), Some(rhs.energy_kev), sort.dir)
                }
                EffPeakCol::Nuclide => cmp_str_ci(&lhs.nuclide, &rhs.nuclide, sort.dir),
            };
            ord.then_with(|| lhs.tag.cmp(&rhs.tag))
        });

        let table_max_h = (ui.available_height() * 0.22).clamp(90.0, 140.0);
        data_table(ui, "eff_peaks_table", Some(table_max_h), |ui| {
            let selectable_peaks: Vec<&PeakRow> =
                peaks.iter().filter(|row| row.is_selectable()).collect();
            let selected_count = selectable_peaks
                .iter()
                .filter(|row| self.selected_peaks.contains(&row.tag))
                .count();
            if let Some(select_all) =
                select_all_checkbox(ui, selected_count, selectable_peaks.len())
            {
                if select_all {
                    for row in &selectable_peaks {
                        self.selected_peaks.insert(row.tag.clone());
                    }
                } else {
                    self.selected_peaks.clear();
                }
            }
            self.sort.header(ui, EffPeakCol::Source, "Source");
            self.sort.header(ui, EffPeakCol::Roi, "ROI");
            self.sort.header(ui, EffPeakCol::Spectrum, "Spectrum");
            self.sort.header(ui, EffPeakCol::Counts, "Counts");
            self.sort.header(ui, EffPeakCol::Yield, "Yield");
            self.sort.header(ui, EffPeakCol::Energy, "Energy");
            self.sort.header(ui, EffPeakCol::Nuclide, "Nuclide");
            ui.end_row();
            for row in sorted {
                self.render_peak_table_row(ui, row, &source_labels);
            }
        });
    }

    fn render_source_activity_and_spectrum_row(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        spectra: &[String],
        em: f32,
    ) {
        ui.label("Ref Activity:");
        ui.horizontal(|ui| {
            luracs_egui_kit::widgets::NumberField::new(&mut draft.activity_val)
                .id_salt("eff_src_activity")
                .range(0.0_f64..=1e9_f64)
                .speed(1.0)
                .width(96.0 * em)
                .show(ui);
            ui.label("±");
            luracs_egui_kit::widgets::NumberField::new(&mut draft.activity_uncert)
                .id_salt("eff_src_activity_unc")
                .range(0.0_f64..=1e9_f64)
                .speed(0.5)
                .width(88.0 * em)
                .show(ui);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "eff_act_u",
                &mut draft.activity_unit,
                ActivityUnit::ALL.iter().map(|&unit| (unit, unit.symbol())),
            )
            .a11y_label("Activity Unit")
            .width(68.0 * em)
            .show(ui);
        });
        ui.label("Spectrum:");
        let prev_spec = draft.spectrum.clone();
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "eff_src_spec",
            &mut draft.spectrum,
            spectra.iter().map(|spec| (spec.clone(), spec.as_str())),
        )
        .a11y_label("Spectrum")
        .show(ui);
        if draft.spectrum != prev_spec {
            draft.apply_spectrum_timestamps(spectrum_manager);
        }
        ui.end_row();
    }

    fn render_source_form(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
    ) {
        let (act_start_txt, act_end_txt) = draft.live_activity_texts();
        let meas_dur_txt = draft.measurement_duration_text();

        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5)
            .max(1.0);
        form_grid(ui, "eff_source_form", 4, |ui| {
            Self::render_source_nuclide_and_half_life_row(
                ui,
                draft,
                spectrum_manager,
                nuclides,
                em,
            );
            Self::render_source_activity_and_spectrum_row(ui, draft, spectrum_manager, spectra, em);
            Self::render_source_timestamps_rows(
                ui,
                draft,
                meas_dur_txt,
                act_start_txt,
                act_end_txt,
            );
            Self::render_source_geometry_rows(
                ui,
                draft,
                detector_area_cm2,
                detector_area_unc_cm2,
                em,
            );
        });
    }

    fn render_source_geometry_rows(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
        em: f32,
    ) {
        // Row 6: Decay Correction + Distance
        ui.label("");
        Checkbox::new(Bind::bound(&mut draft.measurement_decay_compensate))
            .label("Decay Correction")
            .show(ui);
        ui.label("Distance:");
        let mut dist_changed = false;
        let mut dist_u_changed = false;
        ui.horizontal(|ui| {
            dist_changed = luracs_egui_kit::widgets::NumberField::new(&mut draft.distance_cm)
                .id_salt("eff_src_distance")
                .range(0.0_f64..=1e6_f64)
                .speed(0.1)
                .suffix(" cm")
                .width(110.0 * em)
                .show(ui)
                .changed();
            dist_u_changed =
                luracs_egui_kit::widgets::NumberField::new(&mut draft.distance_uncert_cm)
                    .id_salt("eff_src_distance_unc")
                    .a11y_label("Distance uncertainty (± cm)")
                    .range(0.0_f64..=1e6_f64)
                    .speed(0.05)
                    .prefix("± ")
                    .suffix(" cm")
                    .width(120.0 * em)
                    .show(ui)
                    .changed();
        });
        ui.end_row();

        // Row 7: Manual Ω + Solid Angle
        ui.label("");
        let manual_changed = Checkbox::new(Bind::bound(&mut draft.manual_solid_angle))
            .label("Manual Ω")
            .show(ui)
            .value()
            .is_some();
        if !draft.manual_solid_angle && (dist_changed || dist_u_changed || manual_changed) {
            draft.recompute_auto_solid_angle(detector_area_cm2, detector_area_unc_cm2);
        }
        ui.label("Solid Angle:");
        ui.horizontal(|ui| {
            ui.add_enabled_ui(draft.manual_solid_angle, |ui| {
                luracs_egui_kit::widgets::NumberField::new(&mut draft.solid_angle)
                    .id_salt("eff_src_solid_angle")
                    .range(0.0_f64..=1e6_f64)
                    .speed(1e-5)
                    .fixed_decimals(7)
                    .suffix(" sr")
                    .width(120.0 * em)
                    .show(ui);
                luracs_egui_kit::widgets::NumberField::new(&mut draft.solid_angle_uncert)
                    .id_salt("eff_src_solid_angle_unc")
                    .range(0.0_f64..=1e6_f64)
                    .speed(1e-6)
                    .fixed_decimals(7)
                    .prefix("± ")
                    .suffix(" sr")
                    .a11y_label("Solid angle uncertainty (± sr)")
                    .width(130.0 * em)
                    .show(ui);
            });
        });
        ui.end_row();
    }

    fn render_source_nuclide_and_half_life_row(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        em: f32,
    ) {
        ui.label("Nuclide:");
        let prev_nuc = draft.nuclide.clone();
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "eff_src_nuc",
            &mut draft.nuclide,
            nuclides.iter().map(|nuc| (nuc.clone(), nuc.as_str())),
        )
        .a11y_label("Nuclide")
        .show(ui);
        if draft.nuclide != prev_nuc {
            if draft.nuclide == "Other" {
                draft.half_life_val = 0.0_f64;
            } else if let Some(nuc) = spectrum_manager
                .nuclide_library
                .get_nuclide_by_name(&draft.nuclide)
            {
                let half_life = nuc.half_life_s().value;
                if half_life.is_finite() && half_life > 0.0_f64 {
                    let (scaled_val, unit) = TimeUnit::scale(half_life);
                    draft.half_life_val = scaled_val;
                    draft.half_life_unit = unit;
                }
            }
        }
        ui.label("Half Life:");
        ui.horizontal(|ui| {
            luracs_egui_kit::widgets::NumberField::new(&mut draft.half_life_val)
                .id_salt("eff_src_half_life")
                .range(0.0_f64..=1e14_f64)
                .speed(0.1)
                .width(96.0 * em)
                .show(ui);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "eff_hl_u",
                &mut draft.half_life_unit,
                TimeUnit::ALL.iter().map(|&unit| (unit, unit.symbol())),
            )
            .a11y_label("Half Life Unit")
            .width(64.0 * em)
            .show(ui);
        });
        ui.end_row();
    }

    fn render_source_timestamps_rows(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        meas_dur_txt: String,
        act_start_txt: String,
        act_end_txt: String,
    ) {
        // Row 3: Calibration + Measurement Duration
        ui.label("Calibration:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Calibration", Bind::bound(&mut draft.calibration_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Measurement Duration:");
        let mut dur_ro = meas_dur_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement Duration", Bind::bound(&mut dur_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();

        // Row 4: Measurement Start + Measurement End
        ui.label("Measurement Start:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement Start", Bind::bound(&mut draft.meas_start_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Measurement End:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement End", Bind::bound(&mut draft.meas_end_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();

        // Row 5: Activity Start + Activity End
        ui.label("Activity Start:");
        let mut start_ro = act_start_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Activity Start", Bind::bound(&mut start_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Activity End:");
        let mut end_ro = act_end_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Activity End", Bind::bound(&mut end_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();
    }

    fn render_sources_panel(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
    ) {
        let area = self.detector_area_cm2;
        let area_unc = self.detector_area_unc_cm2;

        ui.horizontal_top(|ui| {
            ui.group(|ui| {
                ui.set_min_width(190.0);
                ui.set_max_width(220.0);
                ui.label("Sources:");
                let mut clicked_idx = None;
                egui::ScrollArea::vertical()
                    .id_salt("eff_sources_list_scroll")
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (idx, src) in self.sources.iter().enumerate() {
                            let label = src.display_label();
                            if Button::new(label)
                                .variant(if self.selected_source == Some(idx) {
                                    Variant::look(Emphasis::Soft, Tone::Accent)
                                } else {
                                    Variant::GHOST
                                })
                                .show(ui)
                                .clicked()
                            {
                                clicked_idx = Some(idx);
                            }
                        }
                    });
                if let Some(idx) = clicked_idx {
                    self.sync_draft_to_selected();
                    self.selected_source = Some(idx);
                    self.draft = self.sources.get(idx).map(SourceUiDraft::from_source);
                }
            });

            ui.group(|ui| {
                if let Some(draft) = &mut self.draft {
                    Self::render_source_form(
                        ui,
                        draft,
                        spectrum_manager,
                        nuclides,
                        spectra,
                        area,
                        area_unc,
                    );
                } else {
                    ui.add_enabled(
                        false,
                        egui::Label::new("Add or select a source to edit parameters."),
                    );
                }
            });
        });
    }

    fn render_sources_toolbar(&mut self, ui: &mut egui::Ui) {
        let mut add_clicked = false;
        let mut remove_clicked = false;
        let has_selected_source = self.selected_source.is_some();

        render_footer_bar(
            ui,
            |ui| {
                if Button::new("Add Source")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    add_clicked = true;
                }
                if Button::new("Remove Source")
                    .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                    .enabled(has_selected_source)
                    .show(ui)
                    .clicked()
                {
                    remove_clicked = true;
                }
            },
            |ui| {
                if Button::new("From JSON")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    let dlg = luracs_egui_kit::FileDialog::open().filter("JSON", &["json"]);
                    self.import_slot.open_file(ui.ctx(), dlg);
                }
                if Button::new("To JSON")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    if self.sources.is_empty() {
                        self.set_status(StatusLevel::Warning, "No sources to export.");
                    } else {
                        let dlg = luracs_egui_kit::FileDialog::save()
                            .filter("JSON", &["json"])
                            .file_name("sources.json");
                        self.export_slot.save_file(ui.ctx(), dlg);
                    }
                }
            },
        );

        if add_clicked {
            self.sync_draft_to_selected();
            let name = format!("Source {}", self.source_num);
            self.source_num = self.source_num.saturating_add(1);
            let mut src = EfficiencySource {
                name,
                ..EfficiencySource::default()
            };
            let mut draft = SourceUiDraft::from_source(&src);
            draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
            src = draft.to_source(&src);
            self.sources.push(src);
            self.selected_source = Some(self.sources.len().saturating_sub(1));
            self.draft = Some(draft);
        }
        if remove_clicked {
            self.remove_selected_source();
        }
    }

    fn resolve_source_for_peak(&self, row: &PeakRow) -> Option<&EfficiencySource> {
        if let Some(&idx) = self.peak_sources.get(&row.tag)
            && let Some(src) = self.sources.get(idx)
        {
            return Some(src);
        }
        self.sources.iter().find(|src| {
            nuclides_match(&src.nuclide, &row.nuclide)
                && (src.spectrum == "None" || src.spectrum == row.spectrum)
        })
    }

    /// Applies updated plot theme colors to the efficiency curve plot.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }

    fn set_status(&mut self, level: StatusLevel, msg: impl Into<String>) {
        self.status_level = level;
        self.status_msg = msg.into();
    }

    fn sync_draft_to_selected(&mut self) {
        if let (Some(idx), Some(draft)) = (self.selected_source, &self.draft)
            && let Some(slot) = self.sources.get_mut(idx)
        {
            *slot = draft.to_source(slot);
        }
    }

    fn with_plot(plot: Option<Plot1D>) -> Self {
        Self {
            sort: SortState::new(EffPeakCol::Energy, SortDir::Asc),
            needs_init: true,
            source_num: 0,
            sources: Vec::new(),
            selected_source: None,
            draft: None,
            selected_peaks: HashSet::new(),
            peak_sources: BTreeMap::new(),
            selected_instrument: String::new(),
            detector_area_cm2: 1.0,
            detector_area_unc_cm2: 0.05,
            weighted_fit: true,
            use_pspline: false,
            energies: Vec::new(),
            efficiencies: Vec::new(),
            fit_params: Vec::new(),
            fit_uncerts: Vec::new(),
            robust_uncerts: Vec::new(),
            fit_band: None,
            prediction_band: None,
            pspline_fit: None,
            status_level: StatusLevel::Info,
            status_msg: String::new(),
            plot,
            import_slot: luracs_egui_kit::PendingFileSlot::default(),
            export_slot: luracs_egui_kit::PendingFileSlot::default(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            last_controls_rect: egui::Rect::NOTHING,
            last_plot_rect: egui::Rect::NOTHING,
        }
    }
}

impl fmt::Debug for EfficiencyWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EfficiencyWindow")
            .field("selected_instrument", &self.selected_instrument)
            .field("source_count", &self.sources.len())
            .field("weighted_fit", &self.weighted_fit)
            .field("use_pspline", &self.use_pspline)
            .finish_non_exhaustive()
    }
}

impl PeakRow {
    const fn is_selectable(&self) -> bool {
        self.has_fit && self.has_emission
    }
}

impl SourceUiDraft {
    fn apply_spectrum_timestamps(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(spect) = spectrum_manager.spectrum_registry.get(&self.spectrum) else {
            return;
        };
        let Some(fg) = spect.foreground.as_ref() else {
            return;
        };
        let duration = fg
            .real_time
            .filter(|&val| val > 0.0_f64 && val.is_finite())
            .unwrap_or(fg.live_time);
        if duration <= 0.0_f64 || !duration.is_finite() {
            return;
        }
        let dur_ms = f64_to_i64_saturating((duration * 1000.0_f64).round());
        let delta = SignedDuration::from_millis(dur_ms);
        let (start, end) = match (&fg.start_date, &fg.end_date) {
            (None, None) => return,
            (None, Some(end_dt)) => (
                end_dt.checked_sub(delta).unwrap_or_else(|_| end_dt.clone()),
                end_dt.clone(),
            ),
            (Some(start_dt), None) => (
                start_dt.clone(),
                start_dt
                    .checked_add(delta)
                    .unwrap_or_else(|_| start_dt.clone()),
            ),
            (Some(start_dt), Some(end_dt)) => (start_dt.clone(), end_dt.clone()),
        };
        self.meas_start_str = datetime::to_local_string(&start);
        self.meas_end_str = datetime::to_local_string(&end);
    }

    fn from_source(src: &EfficiencySource) -> Self {
        let (hl_val, hl_unit) = TimeUnit::scale(src.half_life_s);
        let (act_scaled, act_unit) = ActivityUnit::scale_si_uncertain(Uncertain::new(
            src.ref_activity_bq,
            src.ref_activity_uncert_bq,
        ));
        let (act_val, act_uncert) = (act_scaled.value, act_scaled.uncertainty.unwrap_or(0.0_f64));
        Self {
            name: src.name.clone(),
            nuclide: src.nuclide.clone(),
            spectrum: src.spectrum.clone(),
            half_life_val: hl_val,
            half_life_unit: hl_unit,
            activity_val: act_val,
            activity_uncert: act_uncert,
            activity_unit: act_unit,
            calibration_str: datetime::to_local_string(&src.calibration_time),
            meas_start_str: datetime::to_local_string(&src.measurement_start),
            meas_end_str: datetime::to_local_string(&src.measurement_end),
            distance_cm: src.distance_cm,
            distance_uncert_cm: src.distance_uncert_cm,
            solid_angle: src.solid_angle,
            solid_angle_uncert: src.solid_angle_uncert,
            measurement_decay_compensate: src.measurement_decay_compensate,
            manual_solid_angle: src.manual_solid_angle,
        }
    }

    fn live_activity_texts(&self) -> (String, String) {
        let half_life = self.half_life_val * self.half_life_unit.seconds();
        if half_life <= 0.0_f64 || !half_life.is_finite() {
            return (String::new(), String::new());
        }
        let (Some(cal), Some(start), Some(end)) = (
            parse_datetime_local(&self.calibration_str),
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) else {
            return (String::new(), String::new());
        };
        let a0 = Uncertain::new(
            self.activity_unit.to_bq(self.activity_val),
            self.activity_unit.to_bq(self.activity_uncert),
        );
        let dt_calib_s = i64_to_f64(start.duration_since(&cal).as_secs());
        let dt_meas_s = i64_to_f64(end.duration_since(&start).as_secs());

        let a_start = decay_activity_uncertain(a0, half_life, dt_calib_s);
        let (fs, su) = ActivityUnit::scale_si_uncertain(a_start);
        let start_txt = format!(
            "{:.4}±{:.4} {su}",
            fs.value,
            fs.uncertainty.unwrap_or(0.0_f64)
        );

        let end_txt = if self.measurement_decay_compensate {
            let a_end = decay_activity_uncertain(a_start, half_life, dt_meas_s);
            let (fe, eu) = ActivityUnit::scale_si_uncertain(a_end);
            format!(
                "{:.4}±{:.4} {eu}",
                fe.value,
                fe.uncertainty.unwrap_or(0.0_f64)
            )
        } else {
            start_txt.clone()
        };
        (start_txt, end_txt)
    }

    fn measurement_duration_text(&self) -> String {
        match (
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) {
            (Some(start_dt), Some(end_dt)) => {
                format_timedelta_hms(end_dt.duration_since(&start_dt).as_secs())
            }
            _ => String::new(),
        }
    }

    fn recompute_auto_solid_angle(&mut self, detector_area_cm2: f64, detector_area_unc_cm2: f64) {
        if self.manual_solid_angle || detector_area_cm2 <= 0.0_f64 || self.distance_cm <= 0.0_f64 {
            return;
        }
        let (omega, omega_u) = compute_solid_angle(
            detector_area_cm2,
            detector_area_unc_cm2,
            self.distance_cm,
            self.distance_uncert_cm,
        );
        self.solid_angle = omega;
        self.solid_angle_uncert = omega_u;
    }

    fn to_source(&self, fallback: &EfficiencySource) -> EfficiencySource {
        EfficiencySource {
            name: self.name.clone(),
            nuclide: self.nuclide.clone(),
            spectrum: self.spectrum.clone(),
            half_life_s: self.half_life_val * self.half_life_unit.seconds(),
            ref_activity_bq: self.activity_unit.to_bq(self.activity_val),
            ref_activity_uncert_bq: self.activity_unit.to_bq(self.activity_uncert),
            calibration_time: parse_datetime_local(&self.calibration_str)
                .unwrap_or_else(|| fallback.calibration_time.clone()),
            measurement_start: parse_datetime_local(&self.meas_start_str)
                .unwrap_or_else(|| fallback.measurement_start.clone()),
            measurement_end: parse_datetime_local(&self.meas_end_str)
                .unwrap_or_else(|| fallback.measurement_end.clone()),
            distance_cm: self.distance_cm,
            distance_uncert_cm: self.distance_uncert_cm,
            solid_angle: self.solid_angle,
            solid_angle_uncert: self.solid_angle_uncert,
            measurement_decay_compensate: self.measurement_decay_compensate,
            manual_solid_angle: self.manual_solid_angle,
        }
    }
}

/// Computes intrinsic peak efficiency and its 1-sigma uncertainty.
///
/// Uses `int_eff = (cps * measurement_duration_s) / (solid_angle * yield_frac * decays_during_measurement)`,
/// where `cps` is net peak counts per live second (`CountField::N` with `cps = true`),
/// so `cps * measurement_duration_s` accounts for dead time when `real_time != live_time`.
fn compute_point_efficiency(
    source: &EfficiencySource,
    detector_area_cm2: f64,
    detector_area_unc_cm2: f64,
    cps: f64,
    cps_uncert: f64,
    yield_frac: f64,
    yield_uncert: f64,
) -> Result<(f64, f64), String> {
    if source.ref_activity_bq <= 0.0_f64 || !source.ref_activity_bq.is_finite() {
        return Err(format!(
            "Invalid value for Activity (value={}, source={})",
            source.ref_activity_bq, source.name
        ));
    }
    if source.half_life_s <= 0.0_f64 || !source.half_life_s.is_finite() {
        return Err(format!(
            "Invalid value for Half Life (value={}, source={})",
            source.half_life_s, source.name
        ));
    }
    if yield_frac <= 0.0_f64 || !yield_frac.is_finite() {
        return Err(format!(
            "Invalid value for Emission Yield (value={yield_frac}, source={})",
            source.name
        ));
    }
    if cps <= 0.0_f64 || !cps.is_finite() {
        return Err(format!(
            "Invalid value for CPS (value={cps}, source={})",
            source.name
        ));
    }

    let elapsed_s = source
        .measurement_start
        .duration_since(&source.calibration_time)
        .as_secs_f64();
    let a_start = decay_activity_uncertain(
        Uncertain::new(source.ref_activity_bq, source.ref_activity_uncert_bq),
        source.half_life_s,
        elapsed_s,
    );

    let duration_s = source
        .measurement_end
        .duration_since(&source.measurement_start)
        .as_secs_f64();
    if duration_s <= 0.0_f64 || !duration_s.is_finite() {
        return Err(format!(
            "Invalid value for Measurement Duration (value={duration_s}, source={})",
            source.name
        ));
    }

    let (decays, decays_unc) = if source.measurement_decay_compensate {
        let total = integrated_decays_uncertain(a_start, source.half_life_s, duration_s);
        (total.value, total.uncertainty.unwrap_or(0.0_f64))
    } else {
        (
            a_start.value * duration_s,
            a_start.uncertainty.unwrap_or(0.0_f64) * duration_s,
        )
    };
    if decays <= 0.0_f64 || !decays.is_finite() {
        return Err("Expected decays <= 0".into());
    }

    let geom = if source.manual_solid_angle {
        (source.solid_angle, source.solid_angle_uncert)
    } else if source.distance_cm > 0.0_f64 && detector_area_cm2 > 0.0_f64 {
        compute_solid_angle(
            detector_area_cm2,
            detector_area_unc_cm2,
            source.distance_cm,
            source.distance_uncert_cm,
        )
    } else {
        (source.solid_angle, source.solid_angle_uncert)
    };
    if geom.0 <= 0.0_f64 || !geom.0.is_finite() {
        return Err(format!(
            "Invalid value for Solid Angle (value={}, source={})",
            geom.0, source.name
        ));
    }

    let eff = (cps * duration_s) / (geom.0 * yield_frac * decays);
    // NOTE: independent relative uncertainties combine in quadrature:
    // σ_eff / eff = sqrt((σ_cps/cps)^2 + (σ_N/N)^2 + (σ_y/y)^2 + (σ_Ω/Ω)^2).
    let rel = (cps_uncert / cps)
        .hypot(decays_unc / decays)
        .hypot(yield_uncert / yield_frac)
        .hypot(geom.1 / geom.0);
    Ok((eff, eff * rel))
}

/// Computes fractional solid angle `Ω / (4π) = A / (4π d²)` and its 1-sigma
/// propagated uncertainty from detector area (cm²) and distance (cm).
fn compute_solid_angle(
    area_cm2: f64,
    area_unc_cm2: f64,
    distance_cm: f64,
    distance_unc_cm: f64,
) -> (f64, f64) {
    if distance_cm <= 0.0_f64 || area_cm2 <= 0.0_f64 {
        return (0.0_f64, 0.0_f64);
    }
    let omega = area_cm2 / (4.0_f64 * PI * distance_cm * distance_cm);
    // NOTE: quadrature propagation for Ω ∝ A · d⁻² gives
    // σ_Ω / Ω = sqrt((σ_A / A)^2 + (2 · σ_d / d)^2).
    let rel_area = area_unc_cm2 / area_cm2;
    let rel_dist = 2.0_f64 * distance_unc_cm / distance_cm;
    let rel_unc = rel_area.hypot(rel_dist);
    (omega, omega * rel_unc)
}

fn f32_to_i8_clamped(val: f32) -> i8 {
    let clamped = val.round().clamp(0.0_f32, 127.0_f32);
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

fn f64_to_i64_saturating(val: f64) -> i64 {
    if val.is_nan() {
        return 0_i64;
    }
    let bits = val.to_bits();
    let is_neg = (bits >> 63_u32) != 0_u64;
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_i64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return if is_neg { i64::MIN } else { i64::MAX };
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    let mag_i64 = i64::try_from(mag).unwrap_or(i64::MAX);
    if is_neg {
        mag_i64.saturating_neg()
    } else {
        mag_i64
    }
}

/// Formats a signed duration in seconds as `[N day(s), ]H:MM:SS`.
fn format_timedelta_hms(total_seconds: i64) -> String {
    let neg = total_seconds < 0;
    let abs_s = total_seconds.unsigned_abs();
    let days = abs_s / 86_400;
    let rem = abs_s % 86_400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let secs = rem % 60;
    let sign = if neg { "-" } else { "" };
    match days.cmp(&1) {
        std::cmp::Ordering::Equal => format!("{sign}1 day, {hours}:{mins:02}:{secs:02}"),
        std::cmp::Ordering::Greater => format!("{sign}{days} days, {hours}:{mins:02}:{secs:02}"),
        std::cmp::Ordering::Less => format!("{sign}{hours}:{mins:02}:{secs:02}"),
    }
}

fn i64_to_f64(val: i64) -> f64 {
    let mag = u64_to_f64(val.unsigned_abs());
    if val < 0 { -mag } else { mag }
}

fn nuclides_match(lhs: &str, rhs: &str) -> bool {
    if lhs == rhs {
        return true;
    }
    match (NuclideId::from_name(lhs), NuclideId::from_name(rhs)) {
        (Ok(na), Ok(nb)) => na == nb,
        _ => false,
    }
}

/// Parses a user-typed or serialized date-time, preserving explicit offsets and
/// interpreting zone-less strings in the system time zone.
fn parse_datetime_local(raw: &str) -> Option<ZonedDateTime> {
    datetime::parse_local(raw)
}

fn peak_row_from_roi(spec_name: &str, roi: &Roi) -> PeakRow {
    let has_fit = roi.fit.is_some();
    let has_emission = roi.emission.is_some();
    let (nuclide, energy_kev, yield_frac, yield_uncert) = roi.emission.as_ref().map_or_else(
        || {
            let energy = roi
                .get_count_data(CountField::Mu, false)
                .filter(|val| val.is_finite())
                .unwrap_or_else(|| f64::midpoint(roi.roi_bound.0, roi.roi_bound.1));
            ("None".to_owned(), energy, 0.0_f64, 0.0_f64)
        },
        |em| {
            let nuc = em
                .parent_nuclide
                .map_or_else(|| "Other".to_owned(), NuclideId::to_name);
            let energy = em
                .energy_kev
                .as_ref()
                .map_or(0.0_f64, |qty| qty.value.mean());
            let (yf, yu) = em
                .intensity_percent
                .as_ref()
                .map_or((0.0_f64, 0.0_f64), |qty| {
                    (
                        qty.value.mean() / 100.0_f64,
                        qty.value.std_dev() / 100.0_f64,
                    )
                });
            (nuc, energy, yf, yu)
        },
    );

    let display_cps = roi
        .get_count_data(CountField::PeakArea, true)
        .filter(|val| val.is_finite());

    let net_cps = roi
        .get_count_data(CountField::N, true)
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .or_else(|| {
            roi.get_count_data(CountField::PeakArea, true)
                .filter(|val| val.is_finite() && *val > 0.0_f64)
        });

    let net_cps_uncert = roi
        .get_count_data(CountField::NErr, true)
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .or_else(|| {
            roi.get_count_data(CountField::PeakAreaErr, true)
                .filter(|val| val.is_finite() && *val > 0.0_f64)
        })
        .unwrap_or_else(|| {
            let live_time = roi.live_time.max(1e-9_f64);
            net_cps.map_or(0.0_f64, |cps| {
                (cps * live_time).max(1.0_f64).sqrt() / live_time
            })
        });

    let spectrum = if roi.spectrum.is_empty() {
        spec_name.to_owned()
    } else {
        roi.spectrum.clone()
    };

    PeakRow {
        tag: format!("{spectrum}::{}", roi.tag),
        roi_alias: roi.alias.clone(),
        spectrum,
        has_fit,
        has_emission,
        display_cps,
        net_cps,
        net_cps_uncert,
        yield_frac,
        yield_uncert,
        energy_kev,
        nuclide,
    }
}

fn u64_to_f64(val: u64) -> f64 {
    let hi = u32::try_from(val >> 32_u32).unwrap_or(0);
    let lo = u32::try_from(val & 0xFFFF_FFFF_u64).unwrap_or(0);
    f64::from(hi).mul_add(4_294_967_296.0_f64, f64::from(lo))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use luracs_numerics::Quantity;
    use ndarray::Array1;

    use super::*;
    use luracs_core::ForegroundInput;
    use luracs_core::theme::ColorScheme;
    use luracs_domain::{Emission, SpectrumData, dimensionless};
    use luracs_numerics::{BkgType, Fit, FitType};

    struct EfficiencyTestState {
        closed: bool,
        io: IoManager,
        sm: SpectrumManager,
        win: EfficiencyWindow,
    }

    fn make_nuclide_roi(tag: &str, alias: &str, energy_kev: f64, counts: f64) -> Roi {
        let q_e = Quantity::new(energy_kev, 0.5, dimensionless());
        let q_i = Quantity::new(85.0, 1.0, dimensionless());
        let em = Emission {
            parent_nuclide: Some("Cs-137".parse().unwrap()),
            energy_kev: Some(q_e),
            intensity_percent: Some(q_i),
            r#type: None,
        };
        let fit = Fit {
            region_lower: None,
            region_upper: None,
            lower: energy_kev - 10.0,
            upper: energy_kev + 10.0,
            peak: luracs_core::PeakShape::Gaussian {
                amplitude: 100.0_f64,
                amplitude_err: 5.0_f64,
                center: energy_kev,
                center_err: 0.1_f64,
                sigma: 4.0_f64,
                sigma_err: 0.2_f64,
            },
            continuum: luracs_core::ContinuumShape::None,
            quality: luracs_core::FitQuality::default(),
            bkg_est_channels: 3,
            g: counts,
            b: 0.0,
            n: counts,
            peak_area: counts,
            g_err: counts.sqrt(),
            b_err: 0.0,
            n_err: counts.sqrt(),
            peak_area_err: counts.sqrt(),
        };
        Roi {
            tag: tag.to_owned(),
            alias: alias.to_owned(),
            spectrum: "spec_a".to_owned(),
            roi_bound: (0.0, 10.0),
            region_bound: (0.0, 10.0),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: Some(fit),
            roi_counts: counts,
            live_time: 100.0,
            emission: Some(em),
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_core::RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        }
    }

    fn make_spectrum_manager_with_peaks() -> SpectrumManager {
        let dir = std::env::temp_dir().join("luracs_eff_win_sm");
        drop(std::fs::create_dir_all(&dir));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir,
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
        sm.create_spectrum("spec_a", 128, None, false).unwrap();
        sm.set_foreground_spectrum(
            "spec_a",
            ForegroundInput::Raw(SpectrumData {
                y_axis: Array1::from_vec(vec![10.0_f64; 128]),
                channels: 128,
                total_counts: 1280,
                live_time: 100.0,
                real_time: Some(120.0_f64),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: Some(t0),
                end_date: Some(t1),
                spectrum_name: None,
                instrument: None,
            }),
        )
        .unwrap();
        let rois: Vec<Roi> = [
            (122.0_f64, 5000.0_f64),
            (344.0_f64, 3200.0_f64),
            (661.7_f64, 1800.0_f64),
            (1173.2_f64, 950.0_f64),
        ]
        .iter()
        .enumerate()
        .map(|(idx, (energy, counts))| {
            make_nuclide_roi(
                &format!("roi_{idx}"),
                &format!("Peak {idx}"),
                *energy,
                *counts,
            )
        })
        .collect();
        if let Some(spec) = sm.spectrum_registry.get_mut("spec_a") {
            for roi in rois {
                spec.set_roi(roi);
            }
        }
        sm
    }

    fn verify_assign_and_json_roundtrip(harness: &mut Harness<'_, EfficiencyTestState>) {
        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        assert!(
            harness
                .state()
                .win
                .status_msg
                .contains("Assigned efficiency curve to")
        );
        harness.get_by_label("Assign to Instrument Model").click();
        harness.run();
        assert!(
            harness
                .state()
                .win
                .status_msg
                .contains("Assigned efficiency curve to")
        );

        let tmp = std::env::temp_dir().join("luracs_eff_win_test.json");
        drop(std::fs::remove_file(&tmp));
        harness
            .state_mut()
            .win
            .export_slot
            .set_ready_for_test(Some(tmp.clone()));
        harness.run();
        assert!(harness.state().win.status_msg.contains("Saved"));

        harness
            .state_mut()
            .win
            .import_slot
            .set_ready_for_test(Some(tmp.clone()));
        harness.run();
        assert!(harness.state().win.status_msg.contains("Loaded 1 source"));
        assert_eq!(harness.state().win.sources.len(), 2);
        drop(std::fs::remove_file(&tmp));

        harness.get_by_label("Close").click();
        harness.run();
        assert!(harness.state().closed);
    }

    #[test]
    fn decay_and_efficiency_math_matches_python() {
        let a_half =
            decay_activity_uncertain(Uncertain::new(1000.0_f64, 50.0_f64), 100.0_f64, 100.0_f64);
        assert!((a_half.value - 500.0_f64).abs() < 1e-6_f64);
        let a_stable =
            decay_activity_uncertain(Uncertain::new(1000.0_f64, 50.0_f64), 0.0_f64, 100.0_f64);
        assert_eq!(
            (a_stable.value, a_stable.uncertainty),
            (1000.0_f64, Some(50.0_f64))
        );

        let decays =
            integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), 100.0_f64, 100.0_f64);
        let expected = 1000.0_f64 * (100.0_f64 / std::f64::consts::LN_2) * 0.5_f64;
        assert!((decays.value - expected).abs() < 1e-6_f64);
        let decays_zero =
            integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), 100.0_f64, 0.0_f64);
        assert_eq!(
            (decays_zero.value, decays_zero.uncertainty),
            (0.0_f64, Some(0.0_f64))
        );
        let decays_neg =
            integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), -1.0_f64, 5.0_f64);
        assert_eq!(
            (decays_neg.value, decays_neg.uncertainty),
            (5000.0_f64, Some(50.0_f64))
        );

        assert_eq!(
            compute_solid_angle(1.0, 0.1, 0.0_f64, 0.1),
            (0.0_f64, 0.0_f64)
        );
        let (om, om_u) = compute_solid_angle(4.0 * PI * 100.0, 0.0, 10.0, 0.0);
        assert!((om - 1.0).abs() < 1e-9_f64);
        assert!(om_u.abs() < 1e-9_f64);

        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:01:40").unwrap(); // 100s
        let src = EfficiencySource {
            name: "Source 0".into(),
            half_life_s: 1e12,
            ref_activity_bq: 1000.0,
            ref_activity_uncert_bq: 10.0,
            calibration_time: t0.clone(),
            measurement_start: t0.clone(),
            measurement_end: t1,
            distance_cm: 10.0,
            distance_uncert_cm: 0.0,
            measurement_decay_compensate: false,
            ..EfficiencySource::default()
        };
        // solid_angle = 1.0, A = 1000 Bq, yield = 1.0, cps = 50 -> eff = 50 / 1000 = 0.05
        let (eff, unc) =
            compute_point_efficiency(&src, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
        assert!((eff - 0.05).abs() < 1e-9_f64);
        assert!(unc > 0.0_f64);

        // Validation errors match Python's ValueError checks
        drop(compute_point_efficiency(&src, 1.0, 0.0, 50.0, 5.0, 0.0, 0.0).unwrap_err());
        let zero_dur = EfficiencySource {
            measurement_end: t0,
            ..src.clone()
        };
        drop(
            compute_point_efficiency(&zero_dur, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0)
                .unwrap_err(),
        );

        let mut manual_src = EfficiencySource {
            measurement_decay_compensate: true,
            manual_solid_angle: true,
            solid_angle: 0.0,
            ..src
        };
        drop(compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap_err());
        manual_src.solid_angle = 0.05_f64;
        manual_src.solid_angle_uncert = 0.001_f64;
        let (eff_m, _) =
            compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
        assert!((eff_m - 1.0).abs() < 1e-4_f64);
    }

    #[test]
    fn efficiency_source_form_fits_horizontally_at_default_size() {
        let mut win = EfficiencyWindow::new(None);
        win.open();
        let sm = make_spectrum_manager_with_peaks();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io = IoManager::new(
            Path::new("."),
            PathBuf::from("."),
            false,
            noop(),
            noop(),
            noop(),
            noop(),
        );

        let width = 1120.0_f32;
        let height = 760.0_f32;
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(width, height))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (win, sm, io): &mut (EfficiencyWindow, SpectrumManager, IoManager)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    win.render_contents(ui, sm, io, true);
                },
                (win, sm, io),
            );
        harness.run();

        // Column 4 labels and controls must fit inside [1120, 760].
        for label in ["Measurement End:", "Activity End:"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
                "Label '{label}' overflowed horizontally at width {width}: rect={rect:?}"
            );
        }

        // Every text input (including Measurement End and Activity End) in the form
        // must stay within the viewport width.
        let text_inputs: Vec<_> = harness
            .query_all_by_role(egui::accesskit::Role::TextInput)
            .collect();
        assert!(
            !text_inputs.is_empty(),
            "expected source form TextInput controls to be present"
        );
        for node in &text_inputs {
            let rect = node.rect();
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
                "TextInput overflowed horizontally at width {width}: rect={rect:?}"
            );
        }
        // Check `± sr` NumberField fits horizontally.
        let sr_nodes: Vec<_> = harness
            .query_all_by_role(egui::accesskit::Role::SpinButton)
            .filter(|node| {
                let ak = node.accesskit_node();
                let matches = |text: String| text.contains("± ") && text.contains(" sr");
                ak.label().is_some_and(matches) || ak.value().is_some_and(matches)
            })
            .collect();
        assert!(
            !sr_nodes.is_empty(),
            "expected at least one `± sr` NumberField node to be matched"
        );
        for node in &sr_nodes {
            let rect = node.rect();
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
                "± sr control overflowed horizontally at width {width}: rect={rect:?}"
            );
        }

        // Remove the auto-created source so selected_source becomes None -> Remove Source must be disabled.
        harness.get_by_label("Remove Source").click();
        harness.run();
        assert!(harness.state().0.selected_source.is_none());
        let remove_btn = harness.get_by_label("Remove Source");
        assert!(
            remove_btn.accesskit_node().is_disabled(),
            "Remove Source must be disabled when selected_source is None"
        );
    }

    #[test]
    fn kittest_auto_assign_sources_calculate_and_assign() {
        let mut win = EfficiencyWindow::new(None);
        win.open();
        let sm = make_spectrum_manager_with_peaks();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io = IoManager::new(
            Path::new("."),
            PathBuf::from("."),
            false,
            noop(),
            noop(),
            noop(),
            noop(),
        );
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(1120.0, 760.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut EfficiencyTestState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    if !state.closed && state.win.render_contents(ui, &state.sm, &state.io, true) {
                        state.closed = true;
                    }
                },
                EfficiencyTestState {
                    closed: false,
                    io,
                    sm,
                    win,
                },
            );
        harness.run();

        // On open, auto_assign_sources created Source 0 for Cs-137 in spec_a,
        // populated timestamps from spec_a, and auto-checked all 4 fitted+emission peaks!
        assert_eq!(harness.state().win.sources.len(), 1);
        assert_eq!(harness.state().win.selected_peaks.len(), 4);
        assert_eq!(harness.state().win.peak_sources.len(), 4);

        // Add and remove a source via UI buttons.
        harness.get_by_label("Add Source").click();
        harness.run();
        assert_eq!(harness.state().win.sources.len(), 2);
        assert_eq!(harness.state().win.selected_source, Some(1));

        harness.get_by_label("Remove Source").click();
        harness.run();
        assert_eq!(harness.state().win.sources.len(), 1);
        assert_eq!(harness.state().win.selected_source, Some(0));

        // Try assigning before fit.
        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        assert_eq!(
            harness.state().win.status_msg,
            "Calculate a valid 4-parameter fit first."
        );

        // Configure activity + distance on auto-assigned Source 0 and calculate -> 4-param fit runs.
        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
        {
            let src = harness.state_mut().win.sources.first_mut().unwrap();
            src.ref_activity_bq = 3.7e7_f64;
            src.ref_activity_uncert_bq = 1.85e6_f64;
            src.distance_cm = 10.0_f64;
            src.distance_uncert_cm = 0.2_f64;
            src.calibration_time = t0.clone();
            src.measurement_start = t0;
            src.measurement_end = t1;
        }
        harness.state_mut().win.draft = harness
            .state()
            .win
            .sources
            .first()
            .map(SourceUiDraft::from_source);

        harness.get_by_label("Calculate").click();
        harness.run();
        assert_eq!(
            harness.state().win.energies.len(),
            4,
            "status: {}",
            harness.state().win.status_msg
        );
        assert_eq!(
            harness.state().win.fit_params.len(),
            4,
            "status: {}",
            harness.state().win.status_msg
        );
        assert!(harness.state().win.status_msg.contains("Fitted 4 points"));

        verify_assign_and_json_roundtrip(&mut harness);
    }

    #[test]
    fn source_json_roundtrip_and_python_naive_iso() {
        let src = EfficiencySource {
            name: "Source 0".into(),
            nuclide: "Cs137".into(),
            ..EfficiencySource::default()
        };
        let json = serde_json::to_string(&vec![src.clone()]).unwrap();
        let back: Vec<EfficiencySource> = serde_json::from_str(&json).unwrap();
        assert_eq!(back.len(), 1);
        let item = back.first().unwrap();
        assert_eq!(item.name, src.name);
        assert_eq!(item.nuclide, src.nuclide);
        assert_eq!(item.display_label(), "Source 0 - [Cs137]");

        // Python `datetime.isoformat()` produces naive ISO strings without timezone
        let py_json = r#"[{
            "name": "Source 0",
            "nuclide": "Other",
            "spectrum": "None",
            "half_life_s": 1000.0,
            "ref_activity_Bq": 37000.0,
            "ref_activity_uncert_Bq": 500.0,
            "calibration_time": "2026-01-01T12:00:00",
            "measurement_start": "2026-01-02T12:00:00.500000",
            "measurement_end": "2026-01-02T13:00:00",
            "distance_cm": 10.0,
            "distance_uncert_cm": 0.2,
            "solid_angle": 0.001,
            "solid_angle_uncert": 0.0001,
            "measurement_decay_compensate": true,
            "manual_solid_angle": false
        }]"#;
        let parsed: Vec<EfficiencySource> = serde_json::from_str(py_json).unwrap();
        assert_eq!(parsed.len(), 1);
        let py_item = parsed.first().unwrap();
        assert_eq!(py_item.display_label(), "Source 0");
        assert!((py_item.ref_activity_bq - 37000.0_f64).abs() < 1e-9_f64);
    }

    #[test]
    fn timedelta_and_datetime_formatting() {
        assert_eq!(format_timedelta_hms(120), "0:02:00");
        assert_eq!(format_timedelta_hms(90_061), "1 day, 1:01:01");
        assert_eq!(format_timedelta_hms(-65), "-0:01:05");

        assert!(parse_datetime_local("2025-01-01T12:00:00Z").is_some());
        assert!(parse_datetime_local("2025-01-01T12:00:00.123456").is_some());
        assert!(parse_datetime_local("2025-01-01 12:00:00").is_some());
        assert!(parse_datetime_local("invalid").is_none());
    }

    #[test]
    fn unit_conversions_and_scaling() {
        assert_eq!(TimeUnit::ALL.len(), 7);
        assert_eq!(TimeUnit::Min.symbol(), "min");
        assert!((TimeUnit::H.seconds() - 3600.0).abs() < 1e-9_f64);
        assert_eq!(ActivityUnit::ALL.len(), 11);
        assert_eq!(ActivityUnit::KBq.symbol(), "kBq");
        assert!((ActivityUnit::Ci.bq_factor() - 3.7e10).abs() < 1e-6_f64);

        assert_eq!(TimeUnit::scale(0.0_f64), (0.0_f64, TimeUnit::S));
        assert_eq!(TimeUnit::scale(120.0_f64), (2.0_f64, TimeUnit::Min));
        assert_eq!(TimeUnit::scale(1e-7).1, TimeUnit::Us);

        let (s0, u0) = ActivityUnit::scale_si_uncertain(Uncertain::new(0.0_f64, 0.0_f64));
        assert_eq!(
            (s0.value, s0.uncertainty, u0),
            (0.0_f64, Some(0.0_f64), ActivityUnit::Bq)
        );
        let (s1, u1) = ActivityUnit::scale_si_uncertain(Uncertain::new(2_000.0_f64, 100.0_f64));
        assert_eq!(
            (s1.value, s1.uncertainty, u1),
            (2.0_f64, Some(0.1_f64), ActivityUnit::KBq)
        );
        let (s2, u2) = ActivityUnit::scale_si_uncertain(Uncertain::new(0.5_f64, 0.05_f64));
        assert_eq!(
            (s2.value, s2.uncertainty, u2),
            (0.5_f64, Some(0.05_f64), ActivityUnit::Bq)
        );
    }
}
