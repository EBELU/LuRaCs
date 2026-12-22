//! Spectrum ROI registry, overlap grouping, nonlinear peak fitting, and curve evaluation.
//!
//! [`RoiManager`] owns authoritative ROI settings (always keeping `fit: None` in
//! its registry) and writes resolved per-spectrum fits onto each [`Spectrum::rois`],
//! emitting [`RoiManagerEvent`]s for frontends.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use luracs_domain::Color;
use serde_json::{Map, Value};

use crate::core::events::{AppCommand, AppEvent, NewRoi, RoiManagerEvent, SpectrumManagerEvent};
use luracs_domain::{Emission, Roi, Spectrum, SpectrumData};
use luracs_numerics::{
    BkgType, ContinuumMode, ContinuumShape, Fit, FitType, PeakFitOptions, PeakShape, RoiFitRequest,
    RoiWeighting, fit_roi_peaks,
};

const MAX_ROI_CURVE_SEGMENTS: usize = 512;

const MIN_ROI_CURVE_SEGMENTS: usize = 128;
const ROI_CURVE_SAMPLES_PER_SIGMA: f64 = 8.0;

/// Evaluated fitted curves for one merged ROI group on a spectrum, ready for plot rendering.
#[derive(Debug, Clone)]
pub struct EvaluatedRoiGroupCurve {
    /// Fitted continuum curve (`Linear`, `Quadratic`, or `Stepped`), `None` when `BkgType::None`.
    pub continuum_y: Option<Vec<f64>>,
    /// Total fitted model (`sum(peaks) + continuum`), scaled by `1 / live_time` when `is_cps`.
    pub total_y: Vec<f64>,
    /// Uniformly sampled x-axis grid spanning `[x_min, x_max]`.
    pub x: Vec<f64>,
    /// Upper bound of the evaluated group region in axis units (`keV` or channels).
    pub x_max: f64,
    /// Lower bound of the evaluated group region in axis units (`keV` or channels).
    pub x_min: f64,
}

type RoiGroupBuckets = (Vec<(String, f64, f64)>, Vec<String>);

/// Manages spectrum ROI definitions, overlap groupings, peak fitting, and selection state.
///
/// # Examples
///
/// ```
/// use luracs_core::{NewRoi, RoiManager};
///
/// let mut mgr = RoiManager::new();
/// let t1 = mgr.add_roi(NewRoi::new(640.0, 680.0));
/// let t2 = mgr.add_roi(NewRoi::new(670.0, 710.0));
/// assert_eq!(mgr.registry().len(), 2);
/// // Overlapping mergeable ROIs form a single multiplet group.
/// assert_eq!(mgr.groupings().len(), 1);
/// assert!(mgr.groupings()[0].contains(&t1));
/// assert!(mgr.groupings()[0].contains(&t2));
/// ```
#[derive(Debug)]
pub struct RoiManager {
    events: VecDeque<RoiManagerEvent>,
    optimizer_integrate_bins: bool,
    optimizer_max_iter: usize,
    optimizer_tolerance: f64,
    roi_counter: usize,
    roi_groupings: Vec<HashSet<String>>,
    // INVARIANT: Authoritative ROI settings per tag; `fit` is always `None` here while
    // resolved per-spectrum fits live on each `Spectrum::rois`.
    roi_registry: HashMap<String, Roi>,
    selected_roi: Option<String>,
    spectrum_is_bkg_sub: bool,
    spectrum_is_cps: bool,
}

/// Partial update applied to an ROI via [`RoiManager::update_roi_settings`].
#[derive(Debug, Clone, Default)]
pub struct RoiSettingsPatch {
    /// Optional replacement display alias.
    pub alias: Option<String>,
    /// Optional replacement flank channel count (propagated across the ROI's group).
    pub bkg_est_channels: Option<usize>,
    /// Optional replacement continuum model (propagated across the ROI's group).
    pub bkg_type: Option<BkgType>,
    /// Optional replacement peak fitting model (propagated across the ROI's group).
    pub fit_type: Option<FitType>,
    /// Optional toggle for multiplet overlap merging.
    pub merge: Option<bool>,
    /// Optional toggle for interactive plot dragging.
    pub movable: Option<bool>,
    /// Optional replacement residual weighting scheme (propagated across the ROI's group).
    pub weighting: Option<RoiWeighting>,
}

struct ResultRoiContext<'ctx> {
    bkg_type: BkgType,
    fg_live_time: f64,
    fit_type: FitType,
    group_bounds: (f64, f64),
    meta_extra: &'ctx Map<String, Value>,
    spectrum_name: &'ctx str,
}

impl RoiManager {
    /// Inserts a batch of ROIs, recomputes overlap groupings once, and fits each
    /// affected ROI group once across matching spectra.
    pub fn add_and_fit_rois<I: IntoIterator<Item = NewRoi>>(
        &mut self,
        specs: I,
        spectra: &mut HashMap<String, Spectrum>,
        optimizer_use_chi2_weight: bool,
    ) -> Vec<String> {
        let tags = self.add_rois(specs);
        if !tags.is_empty() {
            self.update_roi_tags(spectra, None, Some(&tags), optimizer_use_chi2_weight);
        }
        tags
    }

    /// Inserts a single ROI, recomputes overlap groupings, and returns its generated tag.
    pub fn add_roi(&mut self, spec: NewRoi) -> String {
        let tag = self.insert_roi_entry(spec);
        self.roi_groupings = self.calculate_roi_groups();
        tag
    }

    /// Inserts a batch of ROIs and recomputes overlap groupings once (`O(K log K)`).
    pub fn add_rois<I: IntoIterator<Item = NewRoi>>(&mut self, specs: I) -> Vec<String> {
        let tags: Vec<String> = specs
            .into_iter()
            .map(|spec| self.insert_roi_entry(spec))
            .collect();
        if !tags.is_empty() {
            self.roi_groupings = self.calculate_roi_groups();
        }
        tags
    }

    /// Computes disjoint overlap groups partitioned by `owner_spectrum` for joint multiplet fitting.
    #[must_use]
    pub fn calculate_roi_groups(&self) -> Vec<HashSet<String>> {
        // INVARIANT: Partition by `owner_spectrum` via `BTreeMap` for deterministic ordering;
        // only ROIs with `merge && fit_type != FitType::None` merge on overlapping intervals.
        let mut by_owner: BTreeMap<Option<String>, RoiGroupBuckets> = BTreeMap::new();

        let mut sorted_tags: Vec<&String> = self.roi_registry.keys().collect();
        sorted_tags.sort();
        for tag in sorted_tags {
            if let Some(roi) = self.roi_registry.get(tag) {
                let entry = by_owner.entry(roi.owner_spectrum.clone()).or_default();
                if roi.merge && roi.fit_type != FitType::None {
                    entry
                        .0
                        .push((roi.tag.clone(), roi.roi_bound.0, roi.roi_bound.1));
                } else {
                    entry.1.push(roi.tag.clone());
                }
            }
        }

        let mut groups: Vec<HashSet<String>> = Vec::new();
        for (_, (mut mergeable, singles)) in by_owner {
            mergeable.sort_by(|lhs, rhs| {
                lhs.1
                    .partial_cmp(&rhs.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let mut current: HashSet<String> = HashSet::new();
            let mut current_end = 0.0_f64;
            let mut has_current = false;

            for (tag, low, high) in mergeable {
                if !has_current {
                    current.insert(tag);
                    current_end = high;
                    has_current = true;
                } else if low < current_end {
                    current.insert(tag);
                    current_end = current_end.max(high);
                } else {
                    groups.push(std::mem::take(&mut current));
                    current.insert(tag);
                    current_end = high;
                }
            }
            if !current.is_empty() {
                groups.push(current);
            }

            for tag in singles {
                groups.push(HashSet::from([tag]));
            }
        }
        groups
    }

    /// Removes all ROIs from the registry and from every spectrum in `spectra`.
    pub fn clear_all(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        optimizer_use_chi2_weight: bool,
    ) {
        let mut tags: Vec<String> = self.roi_registry.keys().cloned().collect();
        tags.sort();
        for tag in tags {
            self.remove_roi(spectra, &tag, false, optimizer_use_chi2_weight);
        }
    }

    /// Clears the currently selected ROI tag.
    pub fn clear_selection(&mut self) {
        self.selected_roi = None;
    }

    fn commit_results(&mut self, spectrum: &mut Spectrum, results: Vec<Roi>) {
        for roi in results {
            let tag = roi.tag.clone();
            let spectrum_name = spectrum.name.clone();
            spectrum.set_roi(roi.clone());
            self.emit(RoiManagerEvent::Updated {
                tag,
                spectrum: spectrum_name,
                data: Box::new(roi),
            });
        }
    }

    /// Drains and returns all pending [`RoiManagerEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<RoiManagerEvent> {
        self.events.drain(..).collect()
    }

    fn emit(&mut self, ev: RoiManagerEvent) {
        self.events.push_back(ev);
    }

    fn eval_roi(
        &mut self,
        spectrum: &mut Spectrum,
        roi_group: &HashSet<String>,
        optimizer_use_chi2_weight: bool,
    ) {
        let Some(fg_ref) = spectrum.foreground.as_ref() else {
            return;
        };
        let fg_live_time = effective_live_time(fg_ref);

        // Materialize group members in deterministic ascending-bound order
        // (`HashSet` iteration order is randomized across instances).
        let mut roi_list: Vec<&Roi> = roi_group
            .iter()
            .filter_map(|tag| self.roi_registry.get(tag))
            .collect();
        roi_list.sort_by(|lhs, rhs| {
            lhs.roi_bound
                .0
                .total_cmp(&rhs.roi_bound.0)
                .then_with(|| lhs.roi_bound.1.total_cmp(&rhs.roi_bound.1))
                .then_with(|| lhs.tag.cmp(&rhs.tag))
        });

        let Some(&first) = roi_list.first() else {
            return;
        };

        let bounds: Vec<(f64, f64)> = roi_list.iter().map(|roi| roi.roi_bound).collect();
        let group_min = bounds
            .iter()
            .map(|bound| bound.0.min(bound.1))
            .fold(f64::INFINITY, f64::min);
        let group_max = bounds
            .iter()
            .map(|bound| bound.0.max(bound.1))
            .fold(f64::NEG_INFINITY, f64::max);

        // NOTE: Group-wide fit settings (`fit_type`, `bkg_type`, `weighting`, `bkg_est_channels`)
        // are kept identical across members by `update_roi_settings`, so `first` is representative.
        let fit_type = first.fit_type;

        let mut meta_data = Map::new();
        meta_data.insert(
            "background_subtracted".into(),
            Value::Bool(self.spectrum_is_bkg_sub),
        );
        meta_data.insert(
            "chi2_weighted_err".into(),
            Value::Bool(optimizer_use_chi2_weight),
        );

        // Special case: bkg_sub requested but this spectrum has no bg.
        if spectrum.background.is_none() && self.spectrum_is_bkg_sub {
            let results = build_unfitted_results(
                &roi_list,
                &spectrum.name,
                (group_min, group_max),
                fg_live_time,
                None,
                &meta_data,
            );
            self.commit_results(spectrum, results);
            return;
        }

        // y_axis for counts (this is independent of fit_roi_peaks).
        let Some((fg_y_axis, y_axis)) = self.extract_eval_axes(spectrum, fg_live_time) else {
            return;
        };
        let x_axis: Vec<f64> = spectrum.x_axis.to_vec();

        // Per-ROI counts.
        let per_counts: Vec<f64> = bounds
            .iter()
            .map(|&(lo, hi)| get_roi_counts(&y_axis, &x_axis, lo, hi))
            .collect();
        let total = get_roi_counts(&y_axis, &x_axis, group_min, group_max);

        // Fit only if there is enough signal and the user asked for one.
        // PoissonCash handles sparse trace peaks down to 8 total counts.
        let min_counts = if first.weighting == RoiWeighting::PoissonCash {
            8.0_f64
        } else {
            32.0_f64
        };
        let fit_list: Vec<Option<Fit>> = if total > min_counts && fit_type != FitType::None {
            self.fit_roi_group(
                spectrum,
                &x_axis,
                fg_y_axis,
                &bounds,
                first,
                optimizer_use_chi2_weight,
            )
        } else {
            Vec::new()
        };

        let results = if fit_list.len() == roi_list.len() && fit_list.iter().any(Option::is_some) {
            build_fitted_results(
                &roi_list,
                &spectrum.name,
                (group_min, group_max),
                fg_live_time,
                &per_counts,
                &fit_list,
                &meta_data,
            )
        } else {
            build_unfitted_results(
                &roi_list,
                &spectrum.name,
                (group_min, group_max),
                fg_live_time,
                Some(&per_counts),
                &meta_data,
            )
        };

        self.commit_results(spectrum, results);
    }

    /// Evaluates total fitted curves and continuum curves for every fitted ROI group
    /// on `spectrum` matching `owned_spectrum`, ready for plotting.
    ///
    /// Supports `Gaussian`, `SkewedGaussian` (`Bortel`), `Linear`, `Quadratic`, and
    /// `Stepped` (`Linear + ErfcStep`) continua identically across all frontends.
    #[must_use]
    pub fn evaluate_roi_group_curves(
        &self,
        spectrum: &Spectrum,
        owned_spectrum: Option<&str>,
        is_cps: bool,
    ) -> Vec<EvaluatedRoiGroupCurve> {
        struct GroupAcc {
            continuum: ContinuumShape,
            peaks: Vec<PeakShape>,
            x_max: f64,
            x_min: f64,
        }

        let mut groups: HashMap<(u64, u64), GroupAcc> = HashMap::new();
        let mut resolved_rois: Vec<_> = spectrum.rois.values().collect();
        resolved_rois.sort_by(|lhs, rhs| {
            lhs.roi_bound
                .0
                .total_cmp(&rhs.roi_bound.0)
                .then_with(|| lhs.tag.cmp(&rhs.tag))
        });
        for resolved in resolved_rois {
            let Some(fit) = &resolved.fit else { continue };
            let Some(roi) = self.get_roi(&resolved.tag) else {
                continue;
            };
            if roi.owner_spectrum.as_deref() != owned_spectrum {
                continue;
            }
            let (x_min, x_max) = match (fit.region_lower, fit.region_upper) {
                (Some(lo), Some(hi)) => (lo, hi),
                _ => roi.roi_bound,
            };
            let key = (x_min.to_bits(), x_max.to_bits());
            let entry = groups.entry(key).or_insert_with(|| GroupAcc {
                continuum: ContinuumShape::None,
                peaks: Vec::new(),
                x_max,
                x_min,
            });
            entry.peaks.push(fit.peak);
            if roi.bkg_type != BkgType::None
                && entry.continuum.is_none()
                && !fit.continuum.is_none()
            {
                entry.continuum = fit.continuum.clone();
            }
        }

        let lt = spectrum
            .foreground
            .as_ref()
            .map_or(1.0_f64, |fg| fg.live_time)
            .max(1e-9_f64);
        let scale = if is_cps { 1.0_f64 / lt } else { 1.0_f64 };

        let mut out = Vec::with_capacity(groups.len());
        for group in groups.into_values() {
            if group.peaks.is_empty() {
                continue;
            }
            let x_slice = build_roi_curve_grid(group.x_min, group.x_max, &group.peaks);
            if x_slice.is_empty() {
                continue;
            }
            let mut peaks_y = vec![0.0_f64; x_slice.len()];
            for peak in &group.peaks {
                peak.eval_add_into(&x_slice, &mut peaks_y);
            }
            let mut cont_y = vec![0.0_f64; x_slice.len()];
            group.continuum.eval_into(&x_slice, &mut cont_y);

            let total_y: Vec<f64> = peaks_y
                .iter()
                .zip(cont_y.iter())
                .map(|(&peak_val, &cont_val)| (peak_val + cont_val) * scale)
                .collect();
            let continuum_y = (!group.continuum.is_none()).then(|| {
                cont_y
                    .iter()
                    .map(|&cont_val| cont_val * scale)
                    .collect::<Vec<f64>>()
            });

            out.push(EvaluatedRoiGroupCurve {
                continuum_y,
                total_y,
                x: x_slice,
                x_max: group.x_max,
                x_min: group.x_min,
            });
        }
        out.sort_by(|lhs, rhs| lhs.x_min.total_cmp(&rhs.x_min));
        out
    }

    fn extract_eval_axes(
        &self,
        spectrum: &Spectrum,
        fg_live_time: f64,
    ) -> Option<(Option<Vec<f64>>, Vec<f64>)> {
        if !self.spectrum_is_bkg_sub {
            let fg = spectrum
                .get_foreground(false, false)
                .map_or_else(Vec::new, |arr| arr.to_vec());
            return Some((Some(fg.clone()), fg));
        }
        let bkg_sub: Vec<f64> = spectrum
            .get_bkg_sub(false)?
            .iter()
            .map(|val| val * fg_live_time)
            .collect();
        Some((None, bkg_sub))
    }

    /// Fit a merged ROI group, returning one `Option<Fit>` per bound.
    ///
    /// If the joint multi-Gaussian group fit fails, degrade gracefully by fitting
    /// every member independently instead of dropping the whole group, so one
    /// spurious or empty sub-ROI cannot discard its genuine neighbours.
    fn fit_roi_group(
        &self,
        spectrum: &Spectrum,
        x_axis: &[f64],
        fg_y_axis: Option<Vec<f64>>,
        bounds: &[(f64, f64)],
        first: &Roi,
        optimizer_use_chi2_weight: bool,
    ) -> Vec<Option<Fit>> {
        let fg_y_axis = fg_y_axis.unwrap_or_else(|| {
            spectrum
                .get_foreground(false, false)
                .map_or_else(Vec::new, |arr| arr.to_vec())
        });
        let Some(fg) = spectrum.foreground.as_ref() else {
            return Vec::new();
        };
        let fg_live = effective_live_time(fg);

        let (bg_y_axis, bg_live) = if self.spectrum_is_bkg_sub {
            let bg = spectrum
                .get_background(false, false)
                .map(|arr| arr.to_vec());
            let bg_lt = spectrum.background.as_ref().map(effective_live_time);
            (bg, bg_lt)
        } else {
            (None, None)
        };

        let bkg_est_channels = usize::try_from(first.bkg_est_channels).unwrap_or(0);
        let bg = bg_y_axis.as_deref().zip(bg_live);
        let continuum_mode = match (first.fit_type, first.bkg_type, first.weighting) {
            (FitType::Hypermet, _, _)
            | (_, BkgType::Stepped, _)
            | (_, _, RoiWeighting::PoissonCash) => ContinuumMode::Joint,
            _ => ContinuumMode::FlankLocked,
        };
        let options = PeakFitOptions {
            fit_type: first.fit_type,
            weighting: first.weighting,
            scale_covar_chi2: optimizer_use_chi2_weight,
            bkg_type: first.bkg_type,
            bkg_est_channels,
            continuum_mode,
            max_iter: self.optimizer_max_iter,
            tolerance: self.optimizer_tolerance,
            sigma_prior: None,
            integrate_bins: self.optimizer_integrate_bins,
        };
        let run_fit = |fit_bounds: &[(f64, f64)]| -> Option<Vec<Fit>> {
            let req = RoiFitRequest {
                x_axis,
                fg_counts: &fg_y_axis,
                fg_live_time: fg_live,
                bg,
                bounds: fit_bounds,
                options,
            };
            match fit_roi_peaks(&req) {
                Ok(outcome) if outcome.converged && outcome.fits.len() == fit_bounds.len() => {
                    Some(outcome.fits)
                }
                Ok(_) => {
                    tracing::debug!(
                        spectrum = %spectrum.name,
                        roi_count = fit_bounds.len(),
                        fit_type = ?first.fit_type,
                        "ROI Gaussian fit did not converge"
                    );
                    None
                }
                Err(err) => {
                    tracing::debug!(
                        spectrum = %spectrum.name,
                        roi_count = fit_bounds.len(),
                        error = %err,
                        "ROI Gaussian fit failed"
                    );
                    None
                }
            }
        };

        if let Some(fits) = run_fit(bounds) {
            return fits.into_iter().map(Some).collect();
        }
        if bounds.len() < 2 {
            return vec![None; bounds.len()];
        }

        tracing::debug!(
            spectrum = %spectrum.name,
            roi_count = bounds.len(),
            "Multiplet group fit failed; falling back to independent per-ROI fits"
        );
        bounds
            .iter()
            .map(|bound| {
                run_fit(std::slice::from_ref(bound)).and_then(|fits| fits.into_iter().next())
            })
            .collect()
    }

    /// Returns all resolved ROI entries for `tag` paired with each owning spectrum name.
    #[must_use]
    pub fn get_data_from_roi<'spec>(
        &self,
        spectra: &'spec HashMap<String, Spectrum>,
        tag: &str,
    ) -> Vec<(&'spec String, &'spec Roi)> {
        spectra
            .iter()
            .filter_map(|(name, spec)| spec.rois.get(tag).map(|roi| (name, roi)))
            .collect()
    }

    /// Returns all resolved ROI entries stored on `spectrum_name`, keyed by tag.
    #[must_use]
    pub fn get_data_from_spectrum<'spec>(
        &self,
        spectra: &'spec HashMap<String, Spectrum>,
        spectrum_name: &str,
    ) -> Option<&'spec HashMap<String, Roi>> {
        spectra.get(spectrum_name).map(|spec| &spec.rois)
    }

    /// Returns the authoritative ROI definition registered under `tag`, if present.
    #[must_use]
    pub fn get_roi(&self, tag: &str) -> Option<&Roi> {
        self.roi_registry.get(tag)
    }

    /// Returns the translucent plot fill [`Color`] for `tag` based on singleton vs. multiplet grouping.
    #[must_use]
    pub fn get_roi_color(&self, tag: &str) -> Color {
        for group in &self.roi_groupings {
            if group.contains(tag) {
                return if group.len() == 1 {
                    Color::from_rgba_unmultiplied(0, 0, 255, 20)
                } else {
                    Color::from_rgba_unmultiplied(0, 255, 0, 20)
                };
            }
        }
        Color::TRANSPARENT
    }

    /// Returns the current disjoint overlap groupings used for multiplet fitting.
    #[must_use]
    pub fn groupings(&self) -> &[HashSet<String>] {
        &self.roi_groupings
    }

    fn handle_cmd_add_and_fit_roi(
        &mut self,
        roi: &NewRoi,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        let tag = self.add_roi(roi.clone());
        self.on_roi_change(spectra, &tag, use_chi2, true);
    }

    fn handle_cmd_add_and_select_roi(
        &mut self,
        roi: &NewRoi,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        let tag = self.add_roi(roi.clone());
        self.select_roi(&tag);
        self.on_roi_change(spectra, &tag, use_chi2, true);
    }

    fn handle_cmd_paste_roi_at(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if let AppCommand::PasteRoiAt {
            center_x,
            owner_spectrum,
            width,
        } = cmd
            && let Some(tag) = self.paste_roi_at(*center_x, owner_spectrum.clone(), *width)
        {
            self.on_roi_change(spectra, &tag, use_chi2, true);
        }
    }

    fn handle_cmd_refit_rois(&mut self, cmd: &AppCommand, spectra: &mut HashMap<String, Spectrum>) {
        if let AppCommand::RefitRois {
            spectrum_name,
            roi_tag,
            use_chi2: cmd_chi2,
        } = cmd
        {
            self.refit_roi(
                spectra,
                spectrum_name.as_deref(),
                roi_tag.as_deref(),
                *cmd_chi2,
            );
        }
    }

    fn handle_cmd_set_roi_bkg_sub(&mut self, on: bool, spectra: &mut HashMap<String, Spectrum>) {
        self.set_bkg_sub(on);
        self.update_roi(spectra, None, None, true);
    }

    fn handle_cmd_set_roi_bound_raw(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if let AppCommand::SetRoiBoundRaw { tag, bounds, refit } = cmd {
            self.set_roi_bound_raw(tag, *bounds);
            if *refit {
                self.on_roi_change(spectra, tag, use_chi2, true);
            }
        }
    }

    fn handle_cmd_set_roi_owner(
        &mut self,
        tag: &str,
        owner: Option<&str>,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if self.set_owner_spectrum(tag, owner.map(str::to_owned)) {
            self.on_roi_change(spectra, tag, use_chi2, true);
        }
    }

    /// Executes an [`AppCommand`] targeting ROI state.
    pub fn handle_command(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        match cmd {
            AppCommand::AddRoi(roi) => drop(self.add_roi(*roi.clone())),
            AppCommand::AddAndSelectRoi(roi) => {
                self.handle_cmd_add_and_select_roi(roi, spectra, use_chi2);
            }
            AppCommand::AddAndFitRoi(roi) => {
                self.handle_cmd_add_and_fit_roi(roi, spectra, use_chi2);
            }
            AppCommand::AddRois(rois) => drop(self.add_rois(rois.iter().cloned())),
            AppCommand::AddAndFitRois(rois) => {
                drop(self.add_and_fit_rois(rois.iter().cloned(), spectra, use_chi2));
            }
            AppCommand::PasteRoiAt { .. } => self.handle_cmd_paste_roi_at(cmd, spectra, use_chi2),
            AppCommand::ClearAllRois => self.clear_all(spectra, use_chi2),
            AppCommand::SelectRoi(Some(tag)) => self.select_roi(tag),
            AppCommand::SelectRoi(None) => self.clear_selection(),
            AppCommand::SetRoiBoundRaw { .. } => {
                self.handle_cmd_set_roi_bound_raw(cmd, spectra, use_chi2);
            }
            AppCommand::RemoveRoi { tag } => self.remove_roi(spectra, tag, true, use_chi2),
            AppCommand::SetRoiBkgSub(on) => self.handle_cmd_set_roi_bkg_sub(*on, spectra),
            AppCommand::LoadRoisToSpectrum(rois) => self.load_rois(rois),
            AppCommand::FitRoi { tag, update_all } => {
                self.on_roi_change(spectra, tag, use_chi2, *update_all);
            }
            AppCommand::SetRoiOwner { tag, owner } => {
                self.handle_cmd_set_roi_owner(tag, owner.as_deref(), spectra, use_chi2);
            }
            AppCommand::SetRoiEmission { tag, emission } => {
                self.set_roi_emission(spectra, tag, emission.clone(), use_chi2);
            }
            AppCommand::RefitRois { .. } => self.handle_cmd_refit_rois(cmd, spectra),
            AppCommand::SetRoiCps(cps) => self.set_cps(*cps),
            AppCommand::CreateSpectrum { .. }
            | AppCommand::RemoveSpectrum { .. }
            | AppCommand::UpdateForeground { .. }
            | AppCommand::AddSpectrogram { .. }
            | AppCommand::CloseSpectrogram { .. }
            | AppCommand::ResizeSpectrogramDeque(_)
            | AppCommand::SetSpectrogramPaused { .. }
            | AppCommand::AddSpectrogramRoi { .. }
            | AppCommand::RemoveSpectrogramRoi { .. }
            | AppCommand::ClearSpectrogramRois
            | AppCommand::SetSpectrogramRoiEditMode(_)
            | AppCommand::UpdateSpectrogramRoiBounds { .. }
            | AppCommand::UpdateSpectrogramRoiAlias { .. }
            | AppCommand::StartAcquisitionAll
            | AppCommand::StopAcquisitionAll
            | AppCommand::ResetAllSpectra
            | AppCommand::DisconnectAllDevices
            | AppCommand::CalibrateSpectrum { .. }
            | AppCommand::ImportSpectrumBundle(_)
            | AppCommand::SetTheme { .. }
            | AppCommand::SetSpectrumVisibility { .. }
            | AppCommand::SetSpectrumColor { .. }
            | AppCommand::ClearSpectrumBackground { .. }
            | AppCommand::RenameSpectrum { .. }
            | AppCommand::SetSpectrumRemark { .. }
            | AppCommand::SetSpectrumBackgroundFromLoaded { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::DisconnectDevice { .. }
            | AppCommand::TrackSelectedNuclide { .. }
            | AppCommand::SetInstrumentCalibration { .. }
            | AppCommand::SetInstrumentResolution { .. }
            | AppCommand::SetInstrumentEfficiency { .. }
            | AppCommand::CreateDeconvolvedSpectrum { .. }
            | AppCommand::RunFileIndex
            | AppCommand::LoadLibrarySpectrum { .. }
            | AppCommand::LoadLibrarySpectrogram { .. }
            | AppCommand::LoadRoisToSpectrogram(_)
            | AppCommand::DeleteLibraryFile { .. }
            | AppCommand::UpdateLibrarySpectrum { .. }
            | AppCommand::RenameLibrarySpectrogram { .. }
            | AppCommand::UpdateLibraryRois { .. }
            | AppCommand::SaveLibraryInstrument { .. }
            | AppCommand::SetTabbedSpectrumView(_)
            | AppCommand::ConnectDevice { .. }
            | AppCommand::AddMockDevice
            | AppCommand::RetryBluetooth { .. }
            | AppCommand::ConnectSerialGps { .. }
            | AppCommand::ConnectMockGps
            | AppCommand::DisconnectGps
            | AppCommand::PushExternalGpsData(_)
            | AppCommand::StartSpectrogram { .. }
            | AppCommand::ExportDataLibrary { .. }
            | AppCommand::ImportDataLibrary { .. }
            | AppCommand::ImportDriverFiles { .. }
            | AppCommand::ImportPaths { .. }
            | AppCommand::UpdateRoiSettings { .. }
            | AppCommand::SendDeviceCommand { .. }
            | AppCommand::SaveSpectrumToLibrary { .. }
            | AppCommand::SaveRoisToLibrary { .. }
            | AppCommand::SetSpectrumBackground { .. }
            | AppCommand::EstimateContinuumBackground { .. }
            | AppCommand::ExportSpectrogramToSpectrum { .. } => {}
        }
    }

    /// Reacts to cross-manager [`AppEvent`]s affecting ROI ownership or fits.
    pub fn handle_event(
        &mut self,
        event: &AppEvent,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        match event {
            AppEvent::Spectrum(
                SpectrumManagerEvent::SpectrumCreated(name)
                | SpectrumManagerEvent::SpectrumUpdated(name),
            ) => {
                self.refit_roi(spectra, Some(name), None, use_chi2);
            }
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumRenamed { old_name, new_name }) => {
                self.rename_owner_spectrum(old_name, new_name);
            }
            AppEvent::Spectrum(SpectrumManagerEvent::PeaksImported(peaks)) => {
                drop(self.add_rois(peaks.iter().cloned()));
            }
            AppEvent::Spectrum(SpectrumManagerEvent::VisibilityChanged(name, _)) => {
                self.update_roi(spectra, Some(name), None, use_chi2);
            }
            AppEvent::Settings(crate::settings::SettingsEvent::SettingChanged(changed))
                if changed.category == crate::settings::Category::Optimizer =>
            {
                self.refit_roi(spectra, None, None, use_chi2);
            }
            AppEvent::Spectrum(
                SpectrumManagerEvent::SpectrumRemoved(_)
                | SpectrumManagerEvent::ColorUpdated(_)
                | SpectrumManagerEvent::BackgroundRemoved(_, _)
                | SpectrumManagerEvent::InstrumentDiscovered(_)
                | SpectrumManagerEvent::NewInstrumentLoaded(_),
            )
            | AppEvent::Settings(_)
            | AppEvent::Run(_)
            | AppEvent::Roi(_)
            | AppEvent::Spectrogram(_)
            | AppEvent::FileIndex(_)
            | AppEvent::Io(_)
            | AppEvent::Theme(_)
            | AppEvent::Instrument(_)
            | AppEvent::Nuclide(_) => {}
        }
    }

    fn insert_roi_entry(&mut self, spec: NewRoi) -> String {
        let tag = format!("ROI_{}", self.roi_counter);
        self.roi_counter = self.roi_counter.saturating_add(1);

        let (lo, hi) = (spec.x_low.min(spec.x_high), spec.x_low.max(spec.x_high));
        let alias = spec.alias.unwrap_or_else(|| tag.clone());
        let roi = Roi {
            tag: tag.clone(),
            alias,
            spectrum: String::new(),
            roi_bound: (lo, hi),
            region_bound: (0.0_f64, 0.0_f64),
            fit_type: spec.fit_type,
            bkg_type: spec.bkg_type,
            bkg_est_channels: i32::try_from(spec.bkg_est_channels).unwrap_or(i32::MAX),
            fit: None,
            roi_counts: 0.0_f64,
            live_time: 0.0_f64,
            emission: spec.emission,
            meta: spec.meta,
            merge: spec.merge,
            weighting: spec.weighting,
            owner_spectrum: spec.owner_spectrum,
            movable: spec.movable,
        };
        self.roi_registry.insert(tag.clone(), roi);
        self.emit(RoiManagerEvent::Created { tag: tag.clone() });
        tag
    }

    /// Inserts pre-existing [`Roi`] entries into the registry and emits [`RoiManagerEvent::Created`].
    pub fn load_rois(&mut self, rois: &[Roi]) {
        for roi in rois {
            self.roi_registry.insert(roi.tag.clone(), roi.clone());
            self.emit(RoiManagerEvent::Created {
                tag: roi.tag.clone(),
            });
        }
    }

    /// Creates an empty [`RoiManager`] initialized with default optimizer settings.
    #[must_use]
    pub fn new() -> Self {
        let opt = crate::settings::Optimizer::default();
        Self {
            events: VecDeque::new(),
            optimizer_integrate_bins: opt.integrate_bins,
            optimizer_max_iter: opt.max_iter,
            optimizer_tolerance: opt.tolerance,
            roi_counter: 0,
            roi_groupings: Vec::new(),
            roi_registry: HashMap::new(),
            selected_roi: None,
            spectrum_is_bkg_sub: false,
            spectrum_is_cps: false,
        }
    }

    /// Recomputes overlap groupings after `tag` moved or changed and refits affected groups.
    pub fn on_roi_change(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        tag: &str,
        optimizer_use_chi2_weight: bool,
        update_all: bool,
    ) {
        let old_group = self
            .roi_groupings
            .iter()
            .find(|group| group.contains(tag))
            .cloned()
            .unwrap_or_else(|| HashSet::from([tag.to_owned()]));

        self.roi_groupings = self.calculate_roi_groups();

        if update_all {
            let mut tags: Vec<String> = old_group.into_iter().collect();
            if !tags.iter().any(|existing| existing == tag) {
                tags.push(tag.to_owned());
            }
            self.update_roi_tags(spectra, None, Some(&tags), optimizer_use_chi2_weight);
        } else {
            self.update_roi(spectra, None, Some(tag), optimizer_use_chi2_weight);
        }
    }

    /// Creates a new ROI of the given `width` centered on `center_x` and selects it.
    ///
    /// Returns `None` if `center_x` or `width` is non-finite or `width <= 0.0`.
    pub fn paste_roi_at(
        &mut self,
        center_x: f64,
        owner_spectrum: Option<String>,
        width: f64,
    ) -> Option<String> {
        if !center_x.is_finite() || !width.is_finite() || width <= 0.0_f64 {
            return None;
        }
        let half = width * 0.5_f64;
        let lo = (center_x - half).max(0.0_f64);
        let hi = lo + width;
        let mut nr = NewRoi::new(lo, hi);
        nr.owner_spectrum = owner_spectrum;
        let tag = self.add_roi(nr);
        self.select_roi(&tag);
        Some(tag)
    }

    /// Refits one or all ROI groups on one or all spectra without recomputing overlap groupings.
    pub fn refit_roi(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        spectrum_name: Option<&str>,
        roi_tag: Option<&str>,
        optimizer_use_chi2_weight: bool,
    ) {
        if self.roi_registry.is_empty() {
            return;
        }

        let names: Vec<String> = spectrum_name.map_or_else(
            || spectra.keys().cloned().collect(),
            |name| vec![name.to_owned()],
        );
        let tags: Vec<String> = roi_tag.map_or_else(
            || self.roi_registry.keys().cloned().collect(),
            |tag| vec![tag.to_owned()],
        );

        for name in names {
            let Some(spectrum) = spectra.get_mut(&name) else {
                continue;
            };
            let mut updated: HashSet<String> = HashSet::new();

            for tag in &tags {
                if updated.contains(tag) {
                    continue;
                }

                match self.roi_registry.get(tag) {
                    Some(roi) => {
                        if let Some(owner) = &roi.owner_spectrum
                            && owner != &spectrum.name
                        {
                            continue;
                        }
                    }
                    None => continue,
                }

                let Some(group) = self
                    .roi_groupings
                    .iter()
                    .find(|group| group.contains(tag))
                    .cloned()
                else {
                    continue;
                };
                // NOTE: Mark every member of the group evaluated so a multiplet is fitted once per spectrum.
                updated.extend(group.iter().cloned());
                self.eval_roi(spectrum, &group, optimizer_use_chi2_weight);
            }
        }
    }

    /// Returns a read-only reference to the authoritative ROI settings registry.
    #[must_use]
    pub const fn registry(&self) -> &HashMap<String, Roi> {
        &self.roi_registry
    }

    /// Removes `tag` from the registry and all spectra, optionally refitting remaining groups.
    pub fn remove_roi(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        tag: &str,
        update_state: bool,
        optimizer_use_chi2_weight: bool,
    ) {
        if self.roi_registry.remove(tag).is_none() {
            return;
        }

        let mut spec_names: Vec<String> = spectra.keys().cloned().collect();
        spec_names.sort();
        for spec_name in spec_names {
            if let Some(spec) = spectra.get_mut(&spec_name) {
                spec.remove_roi(tag);
            }
        }

        self.emit(RoiManagerEvent::Deleted {
            tag: tag.to_owned(),
        });
        self.roi_groupings = self.calculate_roi_groups();

        if !update_state {
            return;
        }

        let mut updated: HashSet<String> = HashSet::new();
        for group in self.roi_groupings.clone() {
            let mut group_tags: Vec<String> = group.into_iter().collect();
            group_tags.sort();
            for group_tag in &group_tags {
                if updated.insert(group_tag.clone()) {
                    self.on_roi_change(spectra, group_tag, optimizer_use_chi2_weight, true);
                }
            }
        }
    }

    /// Updates `owner_spectrum` on all ROIs owned by `old` after a spectrum rename.
    pub fn rename_owner_spectrum(&mut self, old: &str, new: &str) {
        let mut tags: Vec<String> = self.roi_registry.keys().cloned().collect();
        tags.sort();
        for tag in tags {
            if let Some(roi) = self.roi_registry.get_mut(&tag)
                && roi.owner_spectrum.as_deref() == Some(old)
            {
                roi.owner_spectrum = Some(new.to_owned());
            }
        }
    }

    /// Marks `tag` as the currently selected ROI.
    pub fn select_roi(&mut self, tag: &str) {
        self.selected_roi = Some(tag.to_owned());
    }

    /// Returns the currently selected ROI tag, if any.
    #[must_use]
    pub fn selected_roi(&self) -> Option<&str> {
        self.selected_roi.as_deref()
    }

    /// Returns the width (`|hi - lo|`) of the currently selected ROI, or `None` if none is selected.
    #[must_use]
    pub fn selected_roi_width(&self) -> Option<f64> {
        let tag = self.selected_roi.as_deref()?;
        let roi = self.roi_registry.get(tag)?;
        let width = (roi.roi_bound.1 - roi.roi_bound.0).abs();
        (width.is_finite() && width > 0.0_f64).then_some(width)
    }

    /// Toggles background subtraction for ROI evaluations and emits [`RoiManagerEvent::BkgSubChanged`].
    pub fn set_bkg_sub(&mut self, on: bool) {
        self.spectrum_is_bkg_sub = on;
        self.emit(RoiManagerEvent::BkgSubChanged(on));
    }

    /// Toggles counts-per-second normalization and emits [`RoiManagerEvent::CpsChanged`].
    pub fn set_cps(&mut self, on: bool) {
        self.spectrum_is_cps = on;
        self.emit(RoiManagerEvent::CpsChanged(on));
    }

    /// Toggles Baker–Cousins finite-bin-width Gauss–Legendre quadrature for ROI peak fits.
    pub const fn set_optimizer_integrate_bins(&mut self, integrate_bins: bool) {
        self.optimizer_integrate_bins = integrate_bins;
    }

    /// Updates the nonlinear peak-fitting optimizer iteration cap and convergence tolerance.
    pub const fn set_optimizer_settings(&mut self, max_iter: usize, tolerance: f64) {
        self.optimizer_max_iter = max_iter;
        self.optimizer_tolerance = tolerance;
    }

    /// Reassigns `owner_spectrum` for `tag`, returning `true` if `tag` exists.
    pub fn set_owner_spectrum(&mut self, tag: &str, owner: Option<String>) -> bool {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            roi.owner_spectrum = owner;
            true
        } else {
            false
        }
    }

    /// Updates an ROI's bounds without triggering a refit (used during live plot dragging).
    ///
    /// The caller must invoke [`Self::on_roi_change`] when the drag finishes.
    pub fn set_roi_bound_raw(&mut self, tag: &str, bounds: (f64, f64)) {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            // INVARIANT: Normalize `lo <= hi` mid-drag so overlap grouping never sees inverted bounds.
            let (lo, hi) = (bounds.0.min(bounds.1), bounds.0.max(bounds.1));
            roi.roi_bound = (lo, hi);
        }
    }

    /// Associates or clears a nuclide [`Emission`] on `tag` and refits its group.
    pub fn set_roi_emission(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        tag: &str,
        emission: Option<Emission>,
        optimizer_use_chi2_weight: bool,
    ) {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            roi.emission = emission;
        }
        self.on_roi_change(spectra, tag, optimizer_use_chi2_weight, true);
    }

    /// Returns whether background subtraction is enabled for ROI evaluations.
    #[must_use]
    pub const fn spectrum_is_bkg_sub(&self) -> bool {
        self.spectrum_is_bkg_sub
    }

    /// Returns whether counts-per-second normalization is enabled for ROI plots.
    #[must_use]
    pub const fn spectrum_is_cps(&self) -> bool {
        self.spectrum_is_cps
    }

    /// Evaluates one or all ROIs across one or all spectra using current groupings.
    pub fn update_roi(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        spectrum_name: Option<&str>,
        roi_tag: Option<&str>,
        optimizer_use_chi2_weight: bool,
    ) {
        let single = roi_tag.map(str::to_owned);
        self.update_roi_tags(
            spectra,
            spectrum_name,
            single.as_ref().map(std::slice::from_ref),
            optimizer_use_chi2_weight,
        );
    }

    /// Sets `bounds` on `tag` and immediately recomputes groupings and fits.
    pub fn update_roi_bounds(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        tag: &str,
        bounds: (f64, f64),
        optimizer_use_chi2_weight: bool,
    ) {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            roi.roi_bound = bounds;
        }
        self.on_roi_change(spectra, tag, optimizer_use_chi2_weight, true);
    }

    /// Applies a [`RoiSettingsPatch`] to `tag`, propagates shared group-wide fit parameters
    /// across its overlap group, recomputes groupings, and refits.
    pub fn update_roi_settings(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        tag: &str,
        patch: RoiSettingsPatch,
        optimizer_use_chi2_weight: bool,
    ) {
        let Some(source) = self.roi_registry.get_mut(tag) else {
            return;
        };
        if let Some(alias) = patch.alias {
            source.alias = alias;
        }
        if let Some(fit_type) = patch.fit_type {
            source.fit_type = fit_type;
        }
        if let Some(bkg_type) = patch.bkg_type {
            source.bkg_type = bkg_type;
        }
        if let Some(bkg_est_channels) = patch.bkg_est_channels {
            source.bkg_est_channels = i32::try_from(bkg_est_channels).unwrap_or(i32::MAX);
        }
        if let Some(merge) = patch.merge {
            source.merge = merge;
        }
        if let Some(movable) = patch.movable {
            source.movable = movable;
        }
        if let Some(weighting) = patch.weighting {
            source.weighting = weighting;
        }

        let group = self
            .roi_groupings
            .iter()
            .find(|group| group.contains(tag))
            .cloned()
            .unwrap_or_else(|| HashSet::from([tag.to_owned()]));

        // INVARIANT: Keep `fit_type`, `bkg_type`, `weighting`, and `bkg_est_channels`
        // identical across every member of a merged group before refitting.
        let snapshot = self.roi_registry.get(tag).map(|roi| {
            (
                roi.fit_type,
                roi.bkg_type,
                roi.weighting,
                roi.bkg_est_channels,
            )
        });
        let mut group_tags: Vec<String> = group.into_iter().collect();
        group_tags.sort();
        if let Some((ft, bt, wt, bkg)) = snapshot {
            for group_tag in &group_tags {
                if group_tag == tag {
                    continue;
                }
                if let Some(roi) = self.roi_registry.get_mut(group_tag) {
                    roi.fit_type = ft;
                    roi.bkg_type = bt;
                    roi.weighting = wt;
                    roi.bkg_est_channels = bkg;
                }
            }
        }

        // Recompute overlap groupings in case `merge` or `fit_type` changed.
        self.roi_groupings = self.calculate_roi_groups();

        // Re-eval the whole group.
        for group_tag in &group_tags {
            self.update_roi(spectra, None, Some(group_tag), optimizer_use_chi2_weight);
        }
    }

    fn update_roi_tags(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        spectrum_name: Option<&str>,
        roi_tags: Option<&[String]>,
        optimizer_use_chi2_weight: bool,
    ) {
        if self.roi_registry.is_empty() {
            return;
        }

        let names: Vec<String> = spectrum_name.map_or_else(
            || spectra.keys().cloned().collect(),
            |name| vec![name.to_owned()],
        );
        let tags: Vec<String> = roi_tags.map_or_else(
            || self.roi_registry.keys().cloned().collect(),
            <[String]>::to_vec,
        );

        for name in names {
            let Some(spectrum) = spectra.get_mut(&name) else {
                continue;
            };
            let mut updated: HashSet<String> = HashSet::new();

            for tag in &tags {
                if updated.contains(tag) {
                    continue;
                }

                // Owner check.
                match self.roi_registry.get(tag) {
                    Some(roi) => {
                        if let Some(owner) = &roi.owner_spectrum
                            && owner != &spectrum.name
                        {
                            continue;
                        }
                    }
                    None => continue,
                }

                // Find and evaluate its group.
                let Some(group) = self
                    .roi_groupings
                    .iter()
                    .find(|group| group.contains(tag))
                    .cloned()
                else {
                    continue;
                };
                // NOTE: Mark every member of the group evaluated so a multiplet is fitted once per spectrum.
                updated.extend(group.iter().cloned());
                self.eval_roi(spectrum, &group, optimizer_use_chi2_weight);
            }
        }
    }
}

impl Default for RoiManager {
    fn default() -> Self {
        Self::new()
    }
}

fn build_fitted_results(
    roi_list: &[&Roi],
    spectrum_name: &str,
    group_bounds: (f64, f64),
    fg_live_time: f64,
    per_counts: &[f64],
    fit_list: &[Option<Fit>],
    meta_data: &Map<String, Value>,
) -> Vec<Roi> {
    let Some(&first) = roi_list.first() else {
        return Vec::new();
    };
    let ctx = ResultRoiContext {
        bkg_type: first.bkg_type,
        fg_live_time,
        fit_type: first.fit_type,
        group_bounds,
        meta_extra: meta_data,
        spectrum_name,
    };
    roi_list
        .iter()
        .zip(fit_list.iter())
        .zip(per_counts.iter())
        .map(|((roi, fit), &cnt)| build_result_roi(roi, &ctx, fit.clone(), cnt, fit.is_none()))
        .collect()
}

fn build_result_roi(
    source: &Roi,
    ctx: &ResultRoiContext<'_>,
    fit: Option<Fit>,
    roi_counts: f64,
    include_weighting_in_meta: bool,
) -> Roi {
    let mut meta = Map::new();
    meta.insert("merge".into(), Value::Bool(source.merge));
    meta.insert("movable".into(), Value::Bool(source.movable));
    if include_weighting_in_meta {
        meta.insert(
            "weighting".into(),
            Value::String(source.weighting.as_str().to_owned()),
        );
    }
    for (key, val) in ctx.meta_extra {
        meta.insert(key.clone(), val.clone());
    }

    Roi {
        tag: source.tag.clone(),
        alias: source.alias.clone(),
        spectrum: ctx.spectrum_name.to_owned(),
        roi_bound: source.roi_bound,
        region_bound: ctx.group_bounds,
        fit_type: ctx.fit_type,
        bkg_type: ctx.bkg_type,
        bkg_est_channels: source.bkg_est_channels,
        fit,
        roi_counts,
        live_time: ctx.fg_live_time,
        emission: source.emission.clone(),
        meta,
        merge: source.merge,
        weighting: source.weighting,
        owner_spectrum: source.owner_spectrum.clone(),
        movable: source.movable,
    }
}

/// Build a uniform, bin-independent sampling grid across `[x_min, x_max]` for
/// smooth ROI fit-curve rendering.
///
/// The segment count adapts to the narrowest peak width in `peaks` (targeting
/// at least ~8 samples per $\sigma$) and is clamped to
/// `[MIN_ROI_CURVE_SEGMENTS, MAX_ROI_CURVE_SEGMENTS]`.
fn build_roi_curve_grid(x_min: f64, x_max: f64, peaks: &[PeakShape]) -> Vec<f64> {
    if !x_min.is_finite() || !x_max.is_finite() || x_max <= x_min {
        return Vec::new();
    }
    let span = x_max - x_min;
    let min_sigma = peaks
        .iter()
        .map(|peak| match *peak {
            PeakShape::Gaussian { sigma, .. }
            | PeakShape::SkewedGaussian { sigma, .. }
            | PeakShape::Voigt { sigma, .. }
            | PeakShape::CrystalBall { sigma, .. }
            | PeakShape::Hypermet { sigma, .. } => sigma,
        })
        .filter(|sigma| sigma.is_finite() && *sigma > 0.0_f64)
        .fold(f64::INFINITY, f64::min);

    let n_segments = if min_sigma.is_finite() {
        let desired = ((span / min_sigma) * ROI_CURVE_SAMPLES_PER_SIGMA).ceil();
        if desired.is_finite() {
            f64_to_usize_saturating(desired).clamp(MIN_ROI_CURVE_SEGMENTS, MAX_ROI_CURVE_SEGMENTS)
        } else {
            MAX_ROI_CURVE_SEGMENTS
        }
    } else {
        MIN_ROI_CURVE_SEGMENTS
    };

    let inv_n = 1.0_f64 / f64::from(u32::try_from(n_segments).unwrap_or(512));
    (0..=n_segments)
        .map(|idx| {
            if idx == n_segments {
                x_max
            } else {
                span.mul_add(
                    f64::from(u32::try_from(idx).unwrap_or(u32::MAX)) * inv_n,
                    x_min,
                )
            }
        })
        .collect()
}

fn build_unfitted_results(
    roi_list: &[&Roi],
    spectrum_name: &str,
    group_bounds: (f64, f64),
    fg_live_time: f64,
    per_counts: Option<&[f64]>,
    meta_data: &Map<String, Value>,
) -> Vec<Roi> {
    let Some(&first) = roi_list.first() else {
        return Vec::new();
    };
    let ctx = ResultRoiContext {
        bkg_type: first.bkg_type,
        fg_live_time,
        fit_type: first.fit_type,
        group_bounds,
        meta_extra: meta_data,
        spectrum_name,
    };
    roi_list
        .iter()
        .enumerate()
        .map(|(idx, roi)| {
            let cnt = per_counts
                .and_then(|counts| counts.get(idx).copied())
                .unwrap_or(0.0_f64);
            build_result_roi(roi, &ctx, None, cnt, true)
        })
        .collect()
}

fn effective_live_time(data: &SpectrumData) -> f64 {
    if data.live_time > 0.0_f64 {
        data.live_time
    } else {
        data.real_time.unwrap_or(0.0_f64)
    }
}

fn f64_to_usize_saturating(val: f64) -> usize {
    if val.is_nan() || val <= 0.0_f64 {
        return 0;
    }
    if val.is_infinite() {
        return usize::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let val_u64 = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    usize::try_from(val_u64).unwrap_or(usize::MAX)
}

fn get_roi_counts(y_axis: &[f64], x_axis: &[f64], lower: f64, upper: f64) -> f64 {
    x_axis
        .iter()
        .zip(y_axis.iter())
        .filter(|(x_val, _)| **x_val > lower && **x_val < upper)
        .map(|(_, y_val)| *y_val)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array1;

    /// Fit `bounds` as one merged group and return `(bound, fit)` sorted by bound.
    fn fit_group(spec: Spectrum, bounds: &[(f64, f64)]) -> Vec<((f64, f64), Option<Fit>)> {
        let name = spec.name.clone();
        let mut spectra = HashMap::from([(name.clone(), spec)]);
        let mut mgr = RoiManager::new();
        let specs: Vec<NewRoi> = bounds.iter().map(|&(lo, hi)| NewRoi::new(lo, hi)).collect();
        let tags = mgr.add_and_fit_rois(specs, &mut spectra, true);
        assert_eq!(
            mgr.groupings().len(),
            1,
            "fixture ROIs must form a single group"
        );
        let mut out: Vec<((f64, f64), Option<Fit>)> = tags
            .iter()
            .map(|tag| {
                let roi = spectra
                    .get(&name)
                    .and_then(|spec_ref| spec_ref.rois.get(tag))
                    .unwrap();
                (roi.roi_bound, roi.fit.clone())
            })
            .collect();
        out.sort_by(|lhs, rhs| lhs.0.0.total_cmp(&rhs.0.0));
        out
    }

    fn make_gaussian_spectrum(name: &str) -> Spectrum {
        let mut spec = Spectrum::new(100, name.to_owned());
        let y_vals: Array1<f64> = (0_u32..100)
            .map(|idx| {
                let diff = f64::from(idx) - 50.0_f64;
                300.0_f64.mul_add((-0.5_f64 * diff * diff / 9.0_f64).exp(), 10.0_f64)
            })
            .collect();
        let fg = SpectrumData {
            y_axis: y_vals,
            channels: 100,
            total_counts: 1000,
            live_time: 10.0_f64,
            real_time: Some(12.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        spec.set_foreground(fg, None);
        spec
    }

    fn make_multiplet_spectrum() -> Spectrum {
        let mut spec = Spectrum::new(120, "multi".to_owned());
        let y_vals: Array1<f64> = (0_u32..120)
            .map(|idx| {
                let x_val = f64::from(idx);
                let bkg = 0.08_f64.mul_add(-x_val, 25.0_f64);
                let p1 = 350.0_f64 * (-0.5_f64 * ((x_val - 22.0_f64) / 2.2_f64).powi(2)).exp();
                let p2a = 420.0_f64 * (-0.5_f64 * ((x_val - 54.0_f64) / 2.0_f64).powi(2)).exp();
                let p2b = 260.0_f64 * (-0.5_f64 * ((x_val - 60.0_f64) / 2.0_f64).powi(2)).exp();
                let p3 = 290.0_f64 * (-0.5_f64 * ((x_val - 95.0_f64) / 2.5_f64).powi(2)).exp();
                bkg + p1 + p2a + p2b + p3
            })
            .collect();
        spec.set_foreground(
            SpectrumData {
                y_axis: y_vals,
                channels: 120,
                total_counts: 10_000,
                live_time: 30.0_f64,
                real_time: Some(30.0_f64),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec
    }

    fn spectrum_from(name: &str, x_vals: Vec<f64>, y_vals: Vec<f64>, live_time: f64) -> Spectrum {
        let channels = y_vals.len();
        let mut spec = Spectrum::new(channels, name.to_owned());
        spec.x_axis = Array1::from(x_vals);
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from(y_vals),
                channels,
                total_counts: 0,
                live_time,
                real_time: Some(live_time),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec
    }

    fn assert_roi_maps_match(rois_seq: &HashMap<String, Roi>, rois_batch: &HashMap<String, Roi>) {
        assert_eq!(rois_batch.len(), 4);
        assert_eq!(rois_batch.len(), rois_seq.len());

        let mut seq_tags: Vec<&String> = rois_seq.keys().collect();
        seq_tags.sort();
        for tag in seq_tags {
            let r_seq = rois_seq.get(tag).expect("sequential spectrum missing tag");
            let r_bat = rois_batch.get(tag).expect("batch spectrum missing ROI tag");
            assert_eq!(r_bat.roi_bound, r_seq.roi_bound);
            assert_eq!(r_bat.region_bound, r_seq.region_bound);
            assert!((r_bat.roi_counts - r_seq.roi_counts).abs() < 1e-12_f64);
            let f_seq = r_seq.fit.as_ref().expect("sequential ROI should be fitted");
            let f_bat = r_bat.fit.as_ref().expect("batch ROI should be fitted");
            assert!((f_bat.amplitude() - f_seq.amplitude()).abs() < 1e-10_f64);
            assert!((f_bat.mu() - f_seq.mu()).abs() < 1e-10_f64);
            assert!((f_bat.sigma() - f_seq.sigma()).abs() < 1e-10_f64);
            assert!((f_bat.peak_area - f_seq.peak_area).abs() < 1e-10_f64);
            assert!((f_bat.peak_area_err - f_seq.peak_area_err).abs() < 1e-10_f64);
        }
    }

    #[test]
    fn batch_add_and_fit_rois_matches_sequential_singletons_and_multiplets() {
        let s_base = make_multiplet_spectrum();
        let specs = vec![
            NewRoi::new(14.0_f64, 30.0_f64),
            NewRoi::new(46.0_f64, 58.0_f64), // overlaps next ROI at valley ~57 -> grouped 2-Gaussian fit
            NewRoi::new(57.0_f64, 68.0_f64),
            NewRoi::new(86.0_f64, 104.0_f64),
        ];

        // 1. Sequential AddAndFitRoi
        let mut mgr_seq = RoiManager::new();
        let mut spectra_seq = HashMap::from([("multi".to_owned(), s_base.clone())]);
        for spec in &specs {
            mgr_seq.handle_command(
                &AppCommand::AddAndFitRoi(Box::new(spec.clone())),
                &mut spectra_seq,
                true,
            );
        }

        // 2. Single-pass Batch AddAndFitRois
        let mut mgr_batch = RoiManager::new();
        let mut spectra_batch = HashMap::from([("multi".to_owned(), s_base)]);
        mgr_batch.handle_command(&AppCommand::AddAndFitRois(specs), &mut spectra_batch, true);

        // Empty batch is a clean no-op
        assert_eq!(
            mgr_batch
                .add_and_fit_rois(std::iter::empty(), &mut spectra_batch, true)
                .len(),
            0
        );

        assert_eq!(mgr_batch.registry().len(), 4);
        assert_eq!(
            mgr_batch.groupings().len(),
            3,
            "expected 2 singletons + 1 doublet group"
        );
        assert_eq!(mgr_batch.groupings(), mgr_seq.groupings());

        let rois_seq = &spectra_seq.get("multi").expect("missing multi seq").rois;
        let rois_batch = &spectra_batch
            .get("multi")
            .expect("missing multi batch")
            .rois;
        assert_roi_maps_match(rois_seq, rois_batch);

        // Verify Created events were emitted once per added ROI in batch
        let created_tags: Vec<String> = mgr_batch
            .drain_events()
            .into_iter()
            .filter_map(|ev| {
                if let RoiManagerEvent::Created { tag } = ev {
                    Some(tag)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(created_tags, vec!["ROI_0", "ROI_1", "ROI_2", "ROI_3"]);
    }

    #[test]
    fn evaluate_roi_group_curves_decouples_sampling_from_bin_size() {
        // Coarse 12-bin spectrum where the ROI spans only ~6 bins.
        let x_axis: Array1<f64> = (0_u32..12)
            .map(|idx| f64::mul_add(f64::from(idx), 10.0_f64, 50.0_f64))
            .collect();
        let y_axis: Array1<f64> = x_axis
            .iter()
            .map(|&x_val| {
                400.0_f64.mul_add(
                    (-0.5_f64 * ((x_val - 100.0_f64) / 8.0_f64).powi(2)).exp(),
                    20.0_f64,
                )
            })
            .collect();
        let mut spec = Spectrum::new(12, "coarse");
        spec.x_axis = x_axis;
        spec.set_foreground(
            SpectrumData {
                y_axis,
                channels: 12,
                total_counts: 1_000,
                live_time: 10.0_f64,
                real_time: Some(10.0_f64),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let mut mgr = RoiManager::new();
        let mut roi = NewRoi::new(70.0_f64, 130.0_f64);
        roi.fit_type = FitType::Gaussian;
        roi.bkg_type = BkgType::Linear;
        let mut spectra = HashMap::from([("coarse".to_owned(), spec)]);
        mgr.handle_command(&AppCommand::AddAndFitRoi(Box::new(roi)), &mut spectra, true);

        let curves = mgr.evaluate_roi_group_curves(
            spectra.get("coarse").expect("missing coarse"),
            None,
            false,
        );
        assert_eq!(curves.len(), 1);
        let curve = curves.first().unwrap();
        // Decoupled from the ~6 spectrum bins inside [70, 130]
        assert!(
            curve.x.len() > MIN_ROI_CURVE_SEGMENTS,
            "expected smooth oversampled curve (>= {} pts), got {}",
            MIN_ROI_CURVE_SEGMENTS + 1,
            curve.x.len()
        );
        assert_eq!(curve.x.len(), curve.total_y.len());
        assert_eq!(curve.x.first().copied(), Some(curve.x_min));
        assert_eq!(curve.x.last().copied(), Some(curve.x_max));
        assert!(curve.total_y.iter().all(|val| val.is_finite()));
        let cont = curve
            .continuum_y
            .as_ref()
            .expect("linear continuum expected");
        assert_eq!(cont.len(), curve.x.len());

        // Narrow peak inside a wide ROI gets adaptively more segments (capped at MAX)
        let narrow_grid = build_roi_curve_grid(
            0.0_f64,
            200.0_f64,
            &[PeakShape::Gaussian {
                amplitude: 100.0_f64,
                amplitude_err: 1.0_f64,
                center: 100.0_f64,
                center_err: 0.1_f64,
                sigma: 2.0_f64,
                sigma_err: 0.1_f64,
            }],
        );
        assert_eq!(narrow_grid.len(), MAX_ROI_CURVE_SEGMENTS + 1);
    }

    #[test]
    fn failed_multiplet_group_degrades_to_independent_fits() {
        // Real DetX_Th_Cyklotron.xml channels 553..614 (101.5..112.5 keV). A spurious
        // 3-ROI split [103.0,105.5]/[105.4,107.4]/[107.2,111.2] makes both the
        // joint and the bounded shared-width group fits fail; previously all three
        // ROIs (including the real Th K-beta2 line at 108.8 keV) came back unfitted.
        let y_vals: Vec<f64> = vec![
            1281.0_f64, 1295.0_f64, 1282.0_f64, 1270.0_f64, 1275.0_f64, 1320.0_f64, 1274.0_f64,
            1337.0_f64, 1291.0_f64, 1311.0_f64, 1289.0_f64, 1341.0_f64, 1413.0_f64, 1393.0_f64,
            1498.0_f64, 1661.0_f64, 1782.0_f64, 1979.0_f64, 2005.0_f64, 2301.0_f64, 2356.0_f64,
            2518.0_f64, 2434.0_f64, 2419.0_f64, 2306.0_f64, 2064.0_f64, 1871.0_f64, 1733.0_f64,
            1573.0_f64, 1466.0_f64, 1353.0_f64, 1390.0_f64, 1374.0_f64, 1389.0_f64, 1488.0_f64,
            1422.0_f64, 1465.0_f64, 1673.0_f64, 1611.0_f64, 1660.0_f64, 1641.0_f64, 1634.0_f64,
            1581.0_f64, 1547.0_f64, 1462.0_f64, 1404.0_f64, 1343.0_f64, 1382.0_f64, 1323.0_f64,
            1275.0_f64, 1275.0_f64, 1184.0_f64, 1228.0_f64, 1198.0_f64, 1212.0_f64, 1196.0_f64,
            1228.0_f64, 1226.0_f64, 1218.0_f64, 1210.0_f64, 1250.0_f64,
        ];
        let dx = 0.182_981_f64;
        let x_vals: Vec<f64> = (0..y_vals.len())
            .map(|idx| {
                f64::from(u32::try_from(idx).unwrap_or(u32::MAX)).mul_add(dx, 101.510_836_f64)
            })
            .collect();
        let detx = spectrum_from("detx", x_vals, y_vals, 2638.82_f64);
        let results = fit_group(
            detx,
            &[
                (103.0_f64, 105.5_f64),
                (105.4_f64, 107.4_f64),
                (107.2_f64, 111.2_f64),
            ],
        );

        let kb2 = results
            .get(2)
            .and_then(|item| item.1.as_ref())
            .expect("real 108.8 keV line must still be fitted");
        assert!((kb2.mu() - 108.85_f64).abs() < 0.3_f64, "mu = {}", kb2.mu());
        for (bound, fit) in &results {
            if let Some(fit_val) = fit {
                assert!(
                    fit_val.sigma() >= 0.6_f64 * dx,
                    "{bound:?}: sub-bin sigma {}",
                    fit_val.sigma()
                );
                assert!(fit_val.mu() >= bound.0 - 1.0_f64 && fit_val.mu() <= bound.1 + 1.0_f64);
                assert!(fit_val.peak_area.is_finite() && fit_val.peak_area_err.is_finite());
            }
        }

        // Three narrow HPGe peaks (sigma = 3 ch) spaced 4 ch (unresolvable) and 17 ch.
        let x3: Vec<f64> = (0_u32..120).map(f64::from).collect();
        let y3: Vec<f64> = x3
            .iter()
            .map(|&ch| {
                let gauss =
                    |mu: f64, amp: f64| amp * (-0.5_f64 * ((ch - mu) / 3.0_f64).powi(2)).exp();
                40.0_f64
                    + gauss(50.0_f64, 900.0_f64)
                    + gauss(54.0_f64, 600.0_f64)
                    + gauss(71.0_f64, 700.0_f64)
            })
            .collect();
        let hp = spectrum_from("hpge3", x3, y3, 600.0_f64);
        let results3 = fit_group(
            hp,
            &[
                (40.0_f64, 52.5_f64),
                (52.0_f64, 61.5_f64),
                (61.0_f64, 82.0_f64),
            ],
        );
        assert!(
            results3.iter().filter(|(_, fit)| fit.is_some()).count() >= 2,
            "group must not be dropped wholesale: {results3:?}"
        );
        let resolved = results3
            .get(2)
            .and_then(|item| item.1.as_ref())
            .expect("resolvable 71-ch peak must be fitted");
        assert!(
            (resolved.mu() - 71.0_f64).abs() < 1.0_f64,
            "mu = {}",
            resolved.mu()
        );
        for (bound, fit) in &results3 {
            if let Some(fit_val) = fit {
                assert!(
                    fit_val.sigma() >= 0.6_f64 && fit_val.sigma() < 10.0_f64,
                    "{bound:?}: sigma {}",
                    fit_val.sigma()
                );
            }
        }
    }

    #[test]
    fn roi_manager_crud_and_paste() {
        let mut mgr = RoiManager::default();
        let mut spectra = HashMap::new();
        spectra.insert("s1".to_owned(), make_gaussian_spectrum("s1"));

        mgr.set_cps(true);
        assert!(mgr.spectrum_is_cps());
        mgr.set_bkg_sub(true);
        assert!(mgr.spectrum_is_bkg_sub());

        let mut spec = NewRoi::new(40.0_f64, 60.0_f64);
        spec.alias = Some("Peak50".into());
        let tag0 = mgr.add_roi(spec);
        assert!(mgr.get_roi(&tag0).is_some());
        assert_eq!(mgr.registry().len(), 1);

        mgr.select_roi(&tag0);
        assert_eq!(mgr.selected_roi(), Some(tag0.as_str()));
        assert_eq!(mgr.get_roi_color(&tag0), mgr.get_roi_color(&tag0));
        mgr.clear_selection();
        assert!(mgr.selected_roi().is_none());

        // Copy selected ROI width and paste centered at mouse X without width blowup
        mgr.select_roi(&tag0);
        let pasted1 = mgr.paste_roi_at(200.0_f64, None, 20.0_f64).unwrap();
        assert_eq!(mgr.selected_roi(), Some(pasted1.as_str()));
        assert_eq!(
            mgr.get_roi(&pasted1).unwrap().roi_bound,
            (190.0_f64, 210.0_f64)
        );
        // Repeated copy-paste preserves exact width (20.0)
        let pasted2 = mgr.paste_roi_at(3.0_f64, None, 20.0_f64).unwrap();
        assert_eq!(
            mgr.get_roi(&pasted2).unwrap().roi_bound,
            (0.0_f64, 20.0_f64)
        );

        // Overlapping ROI forms a group
        let tag1 = mgr.add_roi(NewRoi::new(45.0_f64, 65.0_f64));
        assert_ne!(mgr.groupings().len(), 0);

        mgr.update_roi_bounds(&mut spectra, &tag0, (41.0_f64, 59.0_f64), false);
        mgr.set_roi_bound_raw(&tag0, (59.0_f64, 41.0_f64));
        assert_eq!(mgr.get_roi(&tag0).unwrap().roi_bound, (41.0_f64, 59.0_f64));
        assert!(mgr.get_roi(&tag1).is_some());
    }

    #[test]
    fn roi_manager_edge_branches_and_disjoint_groups() {
        let mut mgr = RoiManager::new();
        let mut spectra = HashMap::new();

        // Missing ROI / spectrum early-return paths
        assert_eq!(mgr.get_roi_color("missing"), Color::TRANSPARENT);
        mgr.remove_roi(&mut spectra, "missing", true, false);
        mgr.update_roi_settings(&mut spectra, "missing", RoiSettingsPatch::default(), false);
        mgr.set_roi_emission(&mut spectra, "missing", None, false);
        mgr.set_roi_bound_raw("missing", (1.0_f64, 2.0_f64));
        mgr.on_roi_change(&mut spectra, "missing", false, false);
        mgr.refit_roi(&mut spectra, None, None, false);

        // Non-Gaussian color and disjoint group splitting
        let mut none_spec = NewRoi::new(10.0_f64, 20.0_f64);
        none_spec.fit_type = FitType::None;
        let t_none = mgr.add_roi(none_spec);
        assert_ne!(mgr.get_roi_color(&t_none), Color::TRANSPARENT);

        let t_far = mgr.add_roi(NewRoi::new(70.0_f64, 80.0_f64));
        let groups = mgr.calculate_roi_groups();
        assert_eq!(groups.len(), 2);

        // Spectrum with live_time = 0.0 exercises real_time fallback in effective_live_time
        let mut spec_rt = make_gaussian_spectrum("s_rt");
        if let Some(fg) = spec_rt.foreground.as_mut() {
            fg.live_time = 0.0_f64;
        }
        spectra.insert("s_rt".to_owned(), spec_rt);

        // Flat-zero spectrum exercises non-converged / error fit path
        let mut s_flat = Spectrum::new(100, "s_flat".to_owned());
        s_flat.set_foreground(
            SpectrumData {
                y_axis: Array1::zeros(100),
                channels: 100,
                total_counts: 0,
                live_time: 10.0_f64,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spectra.insert("s_flat".to_owned(), s_flat);

        // update_roi(None, None) & refit_roi(Some, Some)
        mgr.update_roi(&mut spectra, None, None, false);
        mgr.refit_roi(&mut spectra, Some("s_rt"), Some(&t_far), false);
        mgr.on_roi_change(&mut spectra, &t_far, false, false);
    }

    #[test]
    fn roi_manager_settings_fitting_and_events() {
        let mut mgr = RoiManager::default();
        let mut spectra = HashMap::from([("s1".to_owned(), make_gaussian_spectrum("s1"))]);
        let tag0 = mgr.add_roi(NewRoi::new(41.0_f64, 59.0_f64));
        let tag1 = mgr.add_roi(NewRoi::new(45.0_f64, 65.0_f64));

        mgr.update_roi_settings(
            &mut spectra,
            &tag0,
            RoiSettingsPatch {
                alias: Some("Renamed".into()),
                fit_type: Some(FitType::None),
                bkg_type: Some(BkgType::None),
                bkg_est_channels: Some(2),
                merge: Some(false),
                movable: Some(false),
                weighting: Some(RoiWeighting::PoissonSigma),
            },
            false,
        );
        mgr.set_roi_emission(&mut spectra, &tag0, Some(Emission::annihilation()), false);
        assert!(mgr.set_owner_spectrum(&tag0, Some("s1".into())));
        assert!(!mgr.set_owner_spectrum("missing", None));
        mgr.rename_owner_spectrum("s1", "s2");
        assert_eq!(
            mgr.get_roi(&tag0).unwrap().owner_spectrum.as_deref(),
            Some("s2")
        );

        // Re-enable Gaussian fit with bkg_sub=false, then also test bkg_sub=true with background
        mgr.set_bkg_sub(false);
        mgr.update_roi_settings(
            &mut spectra,
            &tag0,
            RoiSettingsPatch {
                fit_type: Some(FitType::Gaussian),
                bkg_type: Some(BkgType::Linear),
                ..Default::default()
            },
            true,
        );
        mgr.update_roi(&mut spectra, Some("s1"), Some(&tag1), false);
        let bg = SpectrumData {
            y_axis: Array1::from_elem(100, 5.0_f64),
            channels: 100,
            total_counts: 500,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        spectra.get_mut("s1").unwrap().set_background(bg, None);
        mgr.set_bkg_sub(true);
        mgr.refit_roi(&mut spectra, None, None, false);

        assert_ne!(mgr.get_data_from_roi(&spectra, &tag1).len(), 0);
        assert!(mgr.get_data_from_spectrum(&spectra, "s1").is_some());

        mgr.remove_roi(&mut spectra, &tag0, true, false);
        mgr.clear_all(&mut spectra, false);
        assert!(mgr.registry().is_empty());

        let roi = Roi {
            tag: "imported".into(),
            alias: "imported".into(),
            spectrum: String::new(),
            roi_bound: (1.0_f64, 2.0_f64),
            region_bound: (0.0_f64, 3.0_f64),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 0.0_f64,
            live_time: 1.0_f64,
            emission: None,
            meta: Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        mgr.load_rois(&[roi]);
        assert_eq!(mgr.registry().len(), 1);
        assert_ne!(mgr.drain_events().len(), 0);
    }
}
