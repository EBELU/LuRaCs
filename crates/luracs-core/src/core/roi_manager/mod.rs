//! Spectrum ROI registry, overlap grouping, nonlinear peak fitting, and curve evaluation.
//!
//! [`RoiManager`] owns authoritative ROI settings (always keeping `fit: None` in
//! its registry) and writes resolved per-spectrum fits onto each [`Spectrum::rois`],
//! emitting [`RoiManagerEvent`]s for frontends.

mod async_worker;
mod curves;
mod dispatch;
mod fitting;
#[cfg(test)]
mod tests;

pub use curves::EvaluatedRoiGroupCurve;

use self::async_worker::AsyncRoiFitWorker;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use luracs_domain::{Color, Emission, Roi, Spectrum};
use luracs_numerics::{BkgType, FitType, RoiWeighting};

use crate::core::events::{NewRoi, RoiManagerEvent};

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
    async_worker: Option<AsyncRoiFitWorker>,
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

    /// Enables non-blocking background ROI peak fitting with coalesced live updates.
    ///
    /// Interactive frontends (such as `luracs-egui`) call this at startup so
    /// nonlinear peak fitting never stalls the UI thread. Headless and unit-test
    /// callers remain synchronous by default.
    pub fn enable_async_fitting(&mut self) {
        if self.async_worker.is_none() {
            self.async_worker = Some(AsyncRoiFitWorker::spawn());
        }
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

    /// Returns whether any asynchronous background ROI fits are queued or in flight.
    #[must_use]
    pub fn has_pending_async_fits(&self) -> bool {
        self.async_worker
            .as_ref()
            .is_some_and(AsyncRoiFitWorker::has_pending)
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
            async_worker: None,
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
}

impl Default for RoiManager {
    fn default() -> Self {
        Self::new()
    }
}
