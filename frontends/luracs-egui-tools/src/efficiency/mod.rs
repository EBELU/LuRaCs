//! Intrinsic efficiency calibration panel computing per-peak efficiencies from
//! reference calibration sources and fitting a 4-parameter efficiency curve.

mod model;
mod physics;
#[cfg(test)]
mod tests;
mod ui;

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_core::{ConfidenceBand, IoManager, PSplineEfficiencyFit, SpectrumManager};
use luracs_egui_kit::chrome::StatusLevel;
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt as _;
use luracs_egui_kit::widgets::apply_default_y_margins;
use luracs_egui_kit::widgets::table_sort::{SortDir, SortState};
use rsplot::{Plot1D, YAxis};

use self::model::{
    EffPeakCol, EfficiencySource, PeakRow, SourceUiDraft, nuclides_match, peak_row_from_roi,
};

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
    palette: crate::ToolPlotPalette,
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

    /// Applies updated plot theme colors to the efficiency curve plot.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        self.palette = crate::ToolPlotPalette::from_resolved(colors);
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
            palette: crate::ToolPlotPalette::default(),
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
