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
    /// Lower bound of the evaluated group region in axis units (`keV` or channels).
    pub x_min: f64,
    /// Upper bound of the evaluated group region in axis units (`keV` or channels).
    pub x_max: f64,
    /// Uniformly sampled x-axis grid spanning `[x_min, x_max]`.
    pub x: Vec<f64>,
    /// Total fitted model (`sum(peaks) + continuum`), scaled by `1 / live_time` when `is_cps`.
    pub total_y: Vec<f64>,
    /// Fitted continuum curve (`Linear`, `Quadratic`, or `Stepped`), `None` when `BkgType::None`.
    pub continuum_y: Option<Vec<f64>>,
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
pub struct RoiManager {
    // INVARIANT: Authoritative ROI settings per tag; `fit` is always `None` here while
    // resolved per-spectrum fits live on each `Spectrum::rois`.
    roi_registry: HashMap<String, Roi>,
    roi_counter: usize,

    spectrum_is_cps: bool,
    spectrum_is_bkg_sub: bool,
    optimizer_max_iter: usize,
    optimizer_tolerance: f64,
    optimizer_integrate_bins: bool,

    roi_groupings: Vec<HashSet<String>>,
    selected_roi: Option<String>,

    events: VecDeque<RoiManagerEvent>,
}

/// Partial update applied to an ROI via [`RoiManager::update_roi_settings`].
#[derive(Debug, Clone, Default)]
pub struct RoiSettingsPatch {
    /// Optional replacement display alias.
    pub alias: Option<String>,
    /// Optional replacement peak fitting model (propagated across the ROI's group).
    pub fit_type: Option<FitType>,
    /// Optional replacement continuum model (propagated across the ROI's group).
    pub bkg_type: Option<BkgType>,
    /// Optional replacement flank channel count (propagated across the ROI's group).
    pub bkg_est_channels: Option<usize>,
    /// Optional toggle for multiplet overlap merging.
    pub merge: Option<bool>,
    /// Optional toggle for interactive plot dragging.
    pub movable: Option<bool>,
    /// Optional replacement residual weighting scheme (propagated across the ROI's group).
    pub weighting: Option<RoiWeighting>,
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
    let (group_min, group_max) = group_bounds;
    let first = roi_list[0];
    roi_list
        .iter()
        .zip(fit_list.iter())
        .zip(per_counts.iter())
        .map(|((r, f), &cnt)| {
            build_result_roi(
                r,
                spectrum_name,
                group_min,
                group_max,
                first.fit_type,
                first.bkg_type,
                fg_live_time,
                f.clone(),
                cnt,
                meta_data,
                f.is_none(),
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_result_roi(
    source: &Roi,
    spectrum_name: &str,
    group_min: f64,
    group_max: f64,
    fit_type: FitType,
    bkg_type: BkgType,
    fg_live_time: f64,
    fit: Option<Fit>,
    roi_counts: f64,
    meta_extra: &Map<String, Value>,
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
    for (k, v) in meta_extra {
        meta.insert(k.clone(), v.clone());
    }

    Roi {
        tag: source.tag.clone(),
        alias: source.alias.clone(),
        spectrum: spectrum_name.to_string(),
        roi_bound: source.roi_bound,
        region_bound: (group_min, group_max),
        fit_type,
        bkg_type,
        bkg_est_channels: source.bkg_est_channels,
        fit,
        roi_counts,
        live_time: fg_live_time,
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
        .filter(|s| s.is_finite() && *s > 0.0)
        .fold(f64::INFINITY, f64::min);

    let n_segments = if min_sigma.is_finite() {
        let desired = ((span / min_sigma) * ROI_CURVE_SAMPLES_PER_SIGMA).ceil();
        if desired.is_finite() {
            (desired as usize).clamp(MIN_ROI_CURVE_SEGMENTS, MAX_ROI_CURVE_SEGMENTS)
        } else {
            MAX_ROI_CURVE_SEGMENTS
        }
    } else {
        MIN_ROI_CURVE_SEGMENTS
    };

    let inv_n = 1.0 / (n_segments as f64);
    (0..=n_segments)
        .map(|i| {
            if i == n_segments {
                x_max
            } else {
                span.mul_add(i as f64 * inv_n, x_min)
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
    let (group_min, group_max) = group_bounds;
    let first = roi_list[0];
    roi_list
        .iter()
        .enumerate()
        .map(|(idx, r)| {
            let cnt = per_counts.map_or(0.0, |counts| counts[idx]);
            build_result_roi(
                r,
                spectrum_name,
                group_min,
                group_max,
                first.fit_type,
                first.bkg_type,
                fg_live_time,
                None,
                cnt,
                meta_data,
                true,
            )
        })
        .collect()
}

fn effective_live_time(data: &SpectrumData) -> f64 {
    if data.live_time > 0.0 {
        data.live_time
    } else {
        data.real_time.unwrap_or(0.0)
    }
}

fn get_roi_counts(y_axis: &[f64], x_axis: &[f64], lower: f64, upper: f64) -> f64 {
    x_axis
        .iter()
        .zip(y_axis.iter())
        .filter(|(x, _)| **x > lower && **x < upper)
        .map(|(_, y)| *y)
        .sum()
}

impl RoiManager {
    /// Inserts a batch of ROIs, recomputes overlap groupings once, and fits each
    /// affected ROI group once across matching spectra.
    pub fn add_and_fit_rois(
        &mut self,
        specs: impl IntoIterator<Item = NewRoi>,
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
    pub fn add_rois(&mut self, specs: impl IntoIterator<Item = NewRoi>) -> Vec<String> {
        let tags: Vec<String> = specs
            .into_iter()
            .map(|s| self.insert_roi_entry(s))
            .collect();
        if !tags.is_empty() {
            self.roi_groupings = self.calculate_roi_groups();
        }
        tags
    }
    /// Computes disjoint overlap groups partitioned by `owner_spectrum` for joint multiplet fitting.
    pub fn calculate_roi_groups(&self) -> Vec<HashSet<String>> {
        // INVARIANT: Partition by `owner_spectrum` via `BTreeMap` for deterministic ordering;
        // only ROIs with `merge && fit_type != FitType::None` merge on overlapping intervals.
        let mut by_owner: BTreeMap<Option<String>, RoiGroupBuckets> = BTreeMap::new();

        for r in self.roi_registry.values() {
            let entry = by_owner.entry(r.owner_spectrum.clone()).or_default();
            if r.merge && r.fit_type != FitType::None {
                entry.0.push((r.tag.clone(), r.roi_bound.0, r.roi_bound.1));
            } else {
                entry.1.push(r.tag.clone());
            }
        }

        let mut groups: Vec<HashSet<String>> = Vec::new();
        for (_, (mut mergeable, singles)) in by_owner {
            mergeable.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

            let mut current: HashSet<String> = HashSet::new();
            let mut current_end: f64 = 0.0;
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
        let tags: Vec<String> = self.roi_registry.keys().cloned().collect();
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
            .filter_map(|t| self.roi_registry.get(t))
            .collect();
        if roi_list.is_empty() {
            return;
        }
        roi_list.sort_by(|a, b| {
            a.roi_bound
                .0
                .total_cmp(&b.roi_bound.0)
                .then_with(|| a.roi_bound.1.total_cmp(&b.roi_bound.1))
                .then_with(|| a.tag.cmp(&b.tag))
        });

        let bounds: Vec<(f64, f64)> = roi_list.iter().map(|r| r.roi_bound).collect();
        let group_min = bounds
            .iter()
            .map(|b| b.0.min(b.1))
            .fold(f64::INFINITY, f64::min);
        let group_max = bounds
            .iter()
            .map(|b| b.0.max(b.1))
            .fold(f64::NEG_INFINITY, f64::max);

        // NOTE: Group-wide fit settings (`fit_type`, `bkg_type`, `weighting`, `bkg_est_channels`)
        // are kept identical across members by `update_roi_settings`, so `roi_list[0]` is representative.
        let first = roi_list[0];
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
            8.0
        } else {
            32.0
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
    pub fn evaluate_roi_group_curves(
        &self,
        spectrum: &Spectrum,
        owned_spectrum: Option<&str>,
        is_cps: bool,
    ) -> Vec<EvaluatedRoiGroupCurve> {
        struct GroupAcc {
            x_min: f64,
            x_max: f64,
            peaks: Vec<PeakShape>,
            continuum: ContinuumShape,
        }

        let mut groups: HashMap<(u64, u64), GroupAcc> = HashMap::new();
        let mut resolved_rois: Vec<_> = spectrum.rois.values().collect();
        resolved_rois.sort_by(|a, b| {
            a.roi_bound
                .0
                .total_cmp(&b.roi_bound.0)
                .then_with(|| a.tag.cmp(&b.tag))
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
                x_min,
                x_max,
                peaks: Vec::new(),
                continuum: ContinuumShape::None,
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
            .map_or(1.0, |f| f.live_time)
            .max(1e-9);
        let scale = if is_cps { 1.0 / lt } else { 1.0 };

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
                .map(|(&p, &c)| (p + c) * scale)
                .collect();
            let continuum_y = (!group.continuum.is_none())
                .then(|| cont_y.iter().map(|&c| c * scale).collect::<Vec<f64>>());

            out.push(EvaluatedRoiGroupCurve {
                x_min: group.x_min,
                x_max: group.x_max,
                x: x_slice,
                total_y,
                continuum_y,
            });
        }
        out.sort_by(|a, b| a.x_min.total_cmp(&b.x_min));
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
                .map(|a| a.to_vec())
                .unwrap_or_default();
            return Some((Some(fg.clone()), fg));
        }
        let bkg_sub: Vec<f64> = spectrum
            .get_bkg_sub(false)?
            .iter()
            .map(|v| v * fg_live_time)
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
                .map(|a| a.to_vec())
                .unwrap_or_default()
        });
        let Some(fg) = spectrum.foreground.as_ref() else {
            return Vec::new();
        };
        let fg_live = effective_live_time(fg);

        let (bg_y_axis, bg_live) = if self.spectrum_is_bkg_sub {
            let bg = spectrum.get_background(false, false).map(|a| a.to_vec());
            let bg_lt = spectrum.background.as_ref().map(effective_live_time);
            (bg, bg_lt)
        } else {
            (None, None)
        };

        let bkg_est_channels = first.bkg_est_channels.max(0) as usize;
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
                Err(e) => {
                    tracing::debug!(
                        spectrum = %spectrum.name,
                        roi_count = fit_bounds.len(),
                        error = %e,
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
            .map(|b| run_fit(std::slice::from_ref(b)).and_then(|fits| fits.into_iter().next()))
            .collect()
    }
    /// Returns all resolved ROI entries for `tag` paired with each owning spectrum name.
    pub fn get_data_from_roi<'a>(
        &self,
        spectra: &'a HashMap<String, Spectrum>,
        tag: &str,
    ) -> Vec<(&'a String, &'a Roi)> {
        spectra
            .iter()
            .filter_map(|(name, spec)| spec.rois.get(tag).map(|roi| (name, roi)))
            .collect()
    }
    /// Returns all resolved ROI entries stored on `spectrum_name`, keyed by tag.
    pub fn get_data_from_spectrum<'a>(
        &self,
        spectra: &'a HashMap<String, Spectrum>,
        spectrum_name: &str,
    ) -> Option<&'a HashMap<String, Roi>> {
        spectra.get(spectrum_name).map(|s| &s.rois)
    }
    /// Returns the authoritative ROI definition registered under `tag`, if present.
    pub fn get_roi(&self, tag: &str) -> Option<&Roi> {
        self.roi_registry.get(tag)
    }
    /// Returns the translucent plot fill [`Color`] for `tag` based on singleton vs. multiplet grouping.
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
    pub fn groupings(&self) -> &[HashSet<String>] {
        &self.roi_groupings
    }

    /// Executes an [`AppCommand`] targeting ROI state.
    pub fn handle_command(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        match cmd {
            AppCommand::AddRoi(roi) => {
                self.add_roi(*roi.clone());
            }
            AppCommand::AddAndSelectRoi(roi) => {
                let tag = self.add_roi(*roi.clone());
                self.select_roi(&tag);
                self.on_roi_change(spectra, &tag, use_chi2, true);
            }
            AppCommand::AddAndFitRoi(roi) => {
                let tag = self.add_roi(*roi.clone());
                self.on_roi_change(spectra, &tag, use_chi2, true);
            }
            AppCommand::AddRois(rois) => {
                drop(self.add_rois(rois.iter().cloned()));
            }
            AppCommand::AddAndFitRois(rois) => {
                drop(self.add_and_fit_rois(rois.iter().cloned(), spectra, use_chi2));
            }
            AppCommand::PasteRoiAt {
                center_x,
                owner_spectrum,
                width,
            } => {
                if let Some(tag) = self.paste_roi_at(*center_x, owner_spectrum.clone(), *width) {
                    self.on_roi_change(spectra, &tag, use_chi2, true);
                }
            }
            AppCommand::ClearAllRois => {
                self.clear_all(spectra, use_chi2);
            }
            AppCommand::SelectRoi(Some(tag)) => {
                self.select_roi(tag);
            }
            AppCommand::SelectRoi(None) => {
                self.clear_selection();
            }
            AppCommand::SetRoiBoundRaw { tag, bounds, refit } => {
                self.set_roi_bound_raw(tag, *bounds);
                if *refit {
                    self.on_roi_change(spectra, tag, use_chi2, true);
                }
            }
            AppCommand::RemoveRoi { tag } => {
                self.remove_roi(spectra, tag, true, use_chi2);
            }
            AppCommand::SetRoiBkgSub(on) => {
                self.set_bkg_sub(*on);
                self.update_roi(spectra, None, None, true);
            }
            AppCommand::LoadRoisToSpectrum(rois) => {
                self.load_rois(rois);
            }
            AppCommand::FitRoi { tag, update_all } => {
                self.on_roi_change(spectra, tag, use_chi2, *update_all);
            }
            AppCommand::SetRoiOwner { tag, owner } => {
                if self.set_owner_spectrum(tag, owner.clone()) {
                    self.on_roi_change(spectra, tag, use_chi2, true);
                }
            }
            AppCommand::SetRoiEmission { tag, emission } => {
                self.set_roi_emission(spectra, tag, emission.clone(), use_chi2);
            }
            AppCommand::RefitRois {
                spectrum_name,
                roi_tag,
                use_chi2: cmd_chi2,
            } => {
                self.refit_roi(
                    spectra,
                    spectrum_name.as_deref(),
                    roi_tag.as_deref(),
                    *cmd_chi2,
                );
            }
            AppCommand::SetRoiCps(cps) => {
                self.set_cps(*cps);
            }
            _ => {}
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
            _ => {}
        }
    }
    fn insert_roi_entry(&mut self, spec: NewRoi) -> String {
        let tag = format!("ROI_{}", self.roi_counter);
        self.roi_counter += 1;

        let (lo, hi) = (spec.x_low.min(spec.x_high), spec.x_low.max(spec.x_high));
        let alias = spec.alias.unwrap_or_else(|| tag.clone());
        let roi = Roi {
            tag: tag.clone(),
            alias,
            spectrum: String::new(),
            roi_bound: (lo, hi),
            region_bound: (0.0, 0.0),
            fit_type: spec.fit_type,
            bkg_type: spec.bkg_type,
            bkg_est_channels: spec.bkg_est_channels as i32,
            fit: None,
            roi_counts: 0.0,
            live_time: 0.0,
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
    pub fn new() -> Self {
        let opt = crate::settings::Optimizer::default();
        Self {
            roi_registry: HashMap::new(),
            roi_counter: 0,
            spectrum_is_cps: false,
            spectrum_is_bkg_sub: false,
            optimizer_max_iter: opt.max_iter,
            optimizer_tolerance: opt.tolerance,
            optimizer_integrate_bins: opt.integrate_bins,
            roi_groupings: Vec::new(),
            selected_roi: None,
            events: VecDeque::new(),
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
            .find(|g| g.contains(tag))
            .cloned()
            .unwrap_or_else(|| HashSet::from([tag.to_string()]));

        self.roi_groupings = self.calculate_roi_groups();

        if update_all {
            let mut tags: Vec<String> = old_group.into_iter().collect();
            if !tags.iter().any(|t| t == tag) {
                tags.push(tag.to_string());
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
        if !center_x.is_finite() || !width.is_finite() || width <= 0.0 {
            return None;
        }
        let half = width * 0.5;
        let lo = (center_x - half).max(0.0);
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
            |n| vec![n.to_string()],
        );
        let tags: Vec<String> = match roi_tag {
            Some(t) => vec![t.to_string()],
            None => self.roi_registry.keys().cloned().collect(),
        };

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
                    Some(r) => {
                        if let Some(o) = &r.owner_spectrum
                            && o != &spectrum.name
                        {
                            continue;
                        }
                    }
                    None => continue,
                }

                let group = match self.roi_groupings.iter().find(|g| g.contains(tag)).cloned() {
                    Some(g) => g,
                    None => continue,
                };
                // NOTE: Mark every member of the group evaluated so a multiplet is fitted once per spectrum.
                updated.extend(group.iter().cloned());
                self.eval_roi(spectrum, &group, optimizer_use_chi2_weight);
            }
        }
    }
    /// Returns a read-only reference to the authoritative ROI settings registry.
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

        for spec in spectra.values_mut() {
            spec.remove_roi(tag);
        }

        self.emit(RoiManagerEvent::Deleted {
            tag: tag.to_string(),
        });
        self.roi_groupings = self.calculate_roi_groups();

        if !update_state {
            return;
        }

        let mut updated: HashSet<String> = HashSet::new();
        for group in self.roi_groupings.clone() {
            for t in &group {
                if updated.insert(t.clone()) {
                    self.on_roi_change(spectra, t, optimizer_use_chi2_weight, true);
                }
            }
        }
    }
    /// Updates `owner_spectrum` on all ROIs owned by `old` after a spectrum rename.
    pub fn rename_owner_spectrum(&mut self, old: &str, new: &str) {
        for r in self.roi_registry.values_mut() {
            if r.owner_spectrum.as_deref() == Some(old) {
                r.owner_spectrum = Some(new.to_string());
            }
        }
    }
    /// Marks `tag` as the currently selected ROI.
    pub fn select_roi(&mut self, tag: &str) {
        self.selected_roi = Some(tag.to_string());
    }
    /// Returns the currently selected ROI tag, if any.
    pub fn selected_roi(&self) -> Option<&str> {
        self.selected_roi.as_deref()
    }
    /// Returns the width (`|hi - lo|`) of the currently selected ROI, or `None` if none is selected.
    pub fn selected_roi_width(&self) -> Option<f64> {
        let tag = self.selected_roi.as_deref()?;
        let roi = self.roi_registry.get(tag)?;
        let width = (roi.roi_bound.1 - roi.roi_bound.0).abs();
        (width.is_finite() && width > 0.0).then_some(width)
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
    /// Updates the nonlinear peak-fitting optimizer iteration cap and convergence tolerance.
    pub const fn set_optimizer_settings(&mut self, max_iter: usize, tolerance: f64) {
        self.optimizer_max_iter = max_iter;
        self.optimizer_tolerance = tolerance;
    }
    /// Toggles Baker–Cousins finite-bin-width Gauss–Legendre quadrature for ROI peak fits.
    pub const fn set_optimizer_integrate_bins(&mut self, integrate_bins: bool) {
        self.optimizer_integrate_bins = integrate_bins;
    }
    /// Reassigns `owner_spectrum` for `tag`, returning `true` if `tag` exists.
    pub fn set_owner_spectrum(&mut self, tag: &str, owner: Option<String>) -> bool {
        if let Some(r) = self.roi_registry.get_mut(tag) {
            r.owner_spectrum = owner;
            true
        } else {
            false
        }
    }
    /// Updates an ROI's bounds without triggering a refit (used during live plot dragging).
    ///
    /// The caller must invoke [`Self::on_roi_change`] when the drag finishes.
    pub fn set_roi_bound_raw(&mut self, tag: &str, bounds: (f64, f64)) {
        if let Some(r) = self.roi_registry.get_mut(tag) {
            // INVARIANT: Normalize `lo <= hi` mid-drag so overlap grouping never sees inverted bounds.
            let (lo, hi) = (bounds.0.min(bounds.1), bounds.0.max(bounds.1));
            r.roi_bound = (lo, hi);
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
        if let Some(r) = self.roi_registry.get_mut(tag) {
            r.emission = emission;
        }
        self.on_roi_change(spectra, tag, optimizer_use_chi2_weight, true);
    }
    /// Returns whether background subtraction is enabled for ROI evaluations.
    pub const fn spectrum_is_bkg_sub(&self) -> bool {
        self.spectrum_is_bkg_sub
    }
    /// Returns whether counts-per-second normalization is enabled for ROI plots.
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
        let single = roi_tag.map(str::to_string);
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
        if let Some(r) = self.roi_registry.get_mut(tag) {
            r.roi_bound = bounds;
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
        if let Some(v) = patch.alias {
            source.alias = v;
        }
        if let Some(v) = patch.fit_type {
            source.fit_type = v;
        }
        if let Some(v) = patch.bkg_type {
            source.bkg_type = v;
        }
        if let Some(v) = patch.bkg_est_channels {
            source.bkg_est_channels = v as i32;
        }
        if let Some(v) = patch.merge {
            source.merge = v;
        }
        if let Some(v) = patch.movable {
            source.movable = v;
        }
        if let Some(v) = patch.weighting {
            source.weighting = v;
        }

        let group = self
            .roi_groupings
            .iter()
            .find(|g| g.contains(tag))
            .cloned()
            .unwrap_or_else(|| HashSet::from([tag.to_string()]));

        // INVARIANT: Keep `fit_type`, `bkg_type`, `weighting`, and `bkg_est_channels`
        // identical across every member of a merged group before refitting.
        let snapshot = self
            .roi_registry
            .get(tag)
            .map(|r| (r.fit_type, r.bkg_type, r.weighting, r.bkg_est_channels));
        if let Some((ft, bt, wt, bkg)) = snapshot {
            for t in &group {
                if t == tag {
                    continue;
                }
                if let Some(r) = self.roi_registry.get_mut(t) {
                    r.fit_type = ft;
                    r.bkg_type = bt;
                    r.weighting = wt;
                    r.bkg_est_channels = bkg;
                }
            }
        }

        // Recompute overlap groupings in case `merge` or `fit_type` changed.
        self.roi_groupings = self.calculate_roi_groups();

        // Re-eval the whole group.
        for t in &group {
            self.update_roi(spectra, None, Some(t), optimizer_use_chi2_weight);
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
            |n| vec![n.to_string()],
        );
        let tags: Vec<String> = match roi_tags {
            Some(t) => t.to_vec(),
            None => self.roi_registry.keys().cloned().collect(),
        };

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
                    Some(r) => {
                        if let Some(o) = &r.owner_spectrum
                            && o != &spectrum.name
                        {
                            continue;
                        }
                    }
                    None => continue,
                }

                // Find and evaluate its group.
                let group = match self.roi_groupings.iter().find(|g| g.contains(tag)).cloned() {
                    Some(g) => g,
                    None => continue,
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

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array1;

    #[test]
    fn evaluate_roi_group_curves_decouples_sampling_from_bin_size() {
        // Coarse 12-bin spectrum where the ROI spans only ~6 bins.
        let x_axis: Array1<f64> = (0..12)
            .map(|i| f64::mul_add(f64::from(i), 10.0, 50.0))
            .collect();
        let y_axis: Array1<f64> = x_axis
            .iter()
            .map(|&x| 400.0f64.mul_add((-0.5 * ((x - 100.0) / 8.0).powi(2)).exp(), 20.0))
            .collect();
        let mut s = Spectrum::new(12, "coarse");
        s.x_axis = x_axis;
        s.set_foreground(
            SpectrumData {
                y_axis,
                channels: 12,
                total_counts: 1_000,
                live_time: 10.0,
                real_time: Some(10.0),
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
        let mut roi = NewRoi::new(70.0, 130.0);
        roi.fit_type = FitType::Gaussian;
        roi.bkg_type = BkgType::Linear;
        let mut spectra = HashMap::from([("coarse".to_string(), s)]);
        mgr.handle_command(&AppCommand::AddAndFitRoi(Box::new(roi)), &mut spectra, true);

        let curves = mgr.evaluate_roi_group_curves(&spectra["coarse"], None, false);
        assert_eq!(curves.len(), 1);
        let c = &curves[0];
        // Decoupled from the ~6 spectrum bins inside [70, 130]
        assert!(
            c.x.len() > MIN_ROI_CURVE_SEGMENTS,
            "expected smooth oversampled curve (>= {} pts), got {}",
            MIN_ROI_CURVE_SEGMENTS + 1,
            c.x.len()
        );
        assert_eq!(c.x.len(), c.total_y.len());
        assert_eq!(c.x.first().copied(), Some(c.x_min));
        assert_eq!(c.x.last().copied(), Some(c.x_max));
        assert!(c.total_y.iter().all(|v| v.is_finite()));
        let cont = c.continuum_y.as_ref().expect("linear continuum expected");
        assert_eq!(cont.len(), c.x.len());

        // Narrow peak inside a wide ROI gets adaptively more segments (capped at MAX)
        let narrow_grid = build_roi_curve_grid(
            0.0,
            200.0,
            &[PeakShape::Gaussian {
                amplitude: 100.0,
                amplitude_err: 1.0,
                center: 100.0,
                center_err: 0.1,
                sigma: 2.0,
                sigma_err: 0.1,
            }],
        );
        assert_eq!(narrow_grid.len(), MAX_ROI_CURVE_SEGMENTS + 1);
    }

    /// Fit `bounds` as one merged group and return `(bound, fit)` sorted by bound.
    fn fit_group(spec: Spectrum, bounds: &[(f64, f64)]) -> Vec<((f64, f64), Option<Fit>)> {
        let name = spec.name.clone();
        let mut spectra = HashMap::from([(name.clone(), spec)]);
        let mut mgr = RoiManager::new();
        let specs: Vec<NewRoi> = bounds.iter().map(|&(l, u)| NewRoi::new(l, u)).collect();
        let tags = mgr.add_and_fit_rois(specs, &mut spectra, true);
        assert_eq!(
            mgr.groupings().len(),
            1,
            "fixture ROIs must form a single group"
        );
        let mut out: Vec<((f64, f64), Option<Fit>)> = tags
            .iter()
            .map(|t| {
                let r = &spectra[&name].rois[t];
                (r.roi_bound, r.fit.clone())
            })
            .collect();
        out.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
        out
    }

    fn make_gaussian_spectrum(name: &str) -> Spectrum {
        let mut s = Spectrum::new(100, name.to_string());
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
            real_time: Some(12.0),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        s.set_foreground(fg, None);
        s
    }

    fn spectrum_from(name: &str, x: Vec<f64>, y: Vec<f64>, live_time: f64) -> Spectrum {
        let n = y.len();
        let mut s = Spectrum::new(n, name.to_string());
        s.x_axis = Array1::from(x);
        s.set_foreground(
            SpectrumData {
                y_axis: Array1::from(y),
                channels: n,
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
        s
    }

    #[test]
    fn test_batch_add_and_fit_rois_matches_sequential_singletons_and_multiplets() {
        let mut s_base = Spectrum::new(120, "multi".to_string());
        let y: Array1<f64> = (0..120)
            .map(|i| {
                let x = f64::from(i);
                let bkg = 0.08_f64.mul_add(-x, 25.0);
                let p1 = 350.0 * (-0.5 * ((x - 22.0) / 2.2).powi(2)).exp();
                let p2a = 420.0 * (-0.5 * ((x - 54.0) / 2.0).powi(2)).exp();
                let p2b = 260.0 * (-0.5 * ((x - 60.0) / 2.0).powi(2)).exp();
                let p3 = 290.0 * (-0.5 * ((x - 95.0) / 2.5).powi(2)).exp();
                bkg + p1 + p2a + p2b + p3
            })
            .collect();
        s_base.set_foreground(
            SpectrumData {
                y_axis: y,
                channels: 120,
                total_counts: 10_000,
                live_time: 30.0,
                real_time: Some(30.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let specs = vec![
            NewRoi::new(14.0, 30.0),
            NewRoi::new(46.0, 58.0), // overlaps next ROI at valley ~57 -> grouped 2-Gaussian fit
            NewRoi::new(57.0, 68.0),
            NewRoi::new(86.0, 104.0),
        ];

        // 1. Sequential AddAndFitRoi
        let mut mgr_seq = RoiManager::new();
        let mut spectra_seq = HashMap::from([("multi".to_string(), s_base.clone())]);
        for spec in &specs {
            mgr_seq.handle_command(
                &AppCommand::AddAndFitRoi(Box::new(spec.clone())),
                &mut spectra_seq,
                true,
            );
        }

        // 2. Single-pass Batch AddAndFitRois
        let mut mgr_batch = RoiManager::new();
        let mut spectra_batch = HashMap::from([("multi".to_string(), s_base)]);
        mgr_batch.handle_command(&AppCommand::AddAndFitRois(specs), &mut spectra_batch, true);

        // Empty batch is a clean no-op
        assert!(
            mgr_batch
                .add_and_fit_rois(std::iter::empty(), &mut spectra_batch, true)
                .is_empty()
        );

        assert_eq!(mgr_batch.registry().len(), 4);
        assert_eq!(
            mgr_batch.groupings().len(),
            3,
            "expected 2 singletons + 1 doublet group"
        );
        assert_eq!(mgr_batch.groupings(), mgr_seq.groupings());

        let rois_seq = &spectra_seq["multi"].rois;
        let rois_batch = &spectra_batch["multi"].rois;
        assert_eq!(rois_batch.len(), 4);
        assert_eq!(rois_batch.len(), rois_seq.len());

        for (tag, r_seq) in rois_seq {
            let r_bat = rois_batch.get(tag).expect("batch spectrum missing ROI tag");
            assert_eq!(r_bat.roi_bound, r_seq.roi_bound);
            assert_eq!(r_bat.region_bound, r_seq.region_bound);
            assert!((r_bat.roi_counts - r_seq.roi_counts).abs() < 1e-12);
            let f_seq = r_seq.fit.as_ref().expect("sequential ROI should be fitted");
            let f_bat = r_bat.fit.as_ref().expect("batch ROI should be fitted");
            assert!((f_bat.a() - f_seq.a()).abs() < 1e-10);
            assert!((f_bat.mu() - f_seq.mu()).abs() < 1e-10);
            assert!((f_bat.sigma() - f_seq.sigma()).abs() < 1e-10);
            assert!((f_bat.peak_area - f_seq.peak_area).abs() < 1e-10);
            assert!((f_bat.peak_area_err - f_seq.peak_area_err).abs() < 1e-10);
        }

        // Verify Created events were emitted once per added ROI in batch
        let created_tags: Vec<String> = mgr_batch
            .drain_events()
            .into_iter()
            .filter_map(|ev| match ev {
                RoiManagerEvent::Created { tag } => Some(tag),
                _ => None,
            })
            .collect();
        assert_eq!(created_tags, vec!["ROI_0", "ROI_1", "ROI_2", "ROI_3"]);
    }

    #[test]
    fn test_failed_multiplet_group_degrades_to_independent_fits() {
        // Real DetX_Th_Cyklotron.xml channels 553..614 (101.5..112.5 keV). A spurious
        // 3-ROI split [103.0,105.5]/[105.4,107.4]/[107.2,111.2] makes both the
        // joint and the bounded shared-width group fits fail; previously all three
        // ROIs (including the real Th K-beta2 line at 108.8 keV) came back unfitted.
        let y: Vec<f64> = [
            1281, 1295, 1282, 1270, 1275, 1320, 1274, 1337, 1291, 1311, 1289, 1341, 1413, 1393,
            1498, 1661, 1782, 1979, 2005, 2301, 2356, 2518, 2434, 2419, 2306, 2064, 1871, 1733,
            1573, 1466, 1353, 1390, 1374, 1389, 1488, 1422, 1465, 1673, 1611, 1660, 1641, 1634,
            1581, 1547, 1462, 1404, 1343, 1382, 1323, 1275, 1275, 1184, 1228, 1198, 1212, 1196,
            1228, 1226, 1218, 1210, 1250,
        ]
        .iter()
        .map(|&v| f64::from(v))
        .collect();
        let dx = 0.182_981_f64;
        let x: Vec<f64> = (0..y.len())
            .map(|k| (k as f64).mul_add(dx, 101.510_836))
            .collect();
        let detx = spectrum_from("detx", x, y, 2638.82);
        let results = fit_group(detx, &[(103.0, 105.5), (105.4, 107.4), (107.2, 111.2)]);

        let kb2 = results[2]
            .1
            .as_ref()
            .expect("real 108.8 keV line must still be fitted");
        assert!((kb2.mu() - 108.85).abs() < 0.3, "mu = {}", kb2.mu());
        for (bound, fit) in &results {
            if let Some(f) = fit {
                assert!(
                    f.sigma() >= 0.6 * dx,
                    "{bound:?}: sub-bin sigma {}",
                    f.sigma()
                );
                assert!(f.mu() >= bound.0 - 1.0 && f.mu() <= bound.1 + 1.0);
                assert!(f.peak_area.is_finite() && f.peak_area_err.is_finite());
            }
        }

        // Three narrow HPGe peaks (sigma = 3 ch) spaced 4 ch (unresolvable) and 17 ch.
        let x3: Vec<f64> = (0..120).map(f64::from).collect();
        let y3: Vec<f64> = x3
            .iter()
            .map(|&c| {
                let g = |mu: f64, a: f64| a * (-0.5 * ((c - mu) / 3.0).powi(2)).exp();
                40.0 + g(50.0, 900.0) + g(54.0, 600.0) + g(71.0, 700.0)
            })
            .collect();
        let hp = spectrum_from("hpge3", x3, y3, 600.0);
        let results3 = fit_group(hp, &[(40.0, 52.5), (52.0, 61.5), (61.0, 82.0)]);
        assert!(
            results3.iter().filter(|(_, f)| f.is_some()).count() >= 2,
            "group must not be dropped wholesale: {results3:?}"
        );
        let resolved = results3[2]
            .1
            .as_ref()
            .expect("resolvable 71-ch peak must be fitted");
        assert!((resolved.mu() - 71.0).abs() < 1.0, "mu = {}", resolved.mu());
        for (bound, fit) in &results3 {
            if let Some(f) = fit {
                assert!(
                    f.sigma() >= 0.6 && f.sigma() < 10.0,
                    "{bound:?}: sigma {}",
                    f.sigma()
                );
            }
        }
    }

    #[test]
    fn test_roi_manager_crud_fitting_groups_and_events() {
        let mut mgr = RoiManager::default();
        let mut spectra = HashMap::new();
        spectra.insert("s1".to_string(), make_gaussian_spectrum("s1"));

        mgr.set_cps(true);
        assert!(mgr.spectrum_is_cps());
        mgr.set_bkg_sub(true);
        assert!(mgr.spectrum_is_bkg_sub());

        let mut spec = NewRoi::new(40.0, 60.0);
        spec.alias = Some("Peak50".into());
        let tag0 = mgr.add_roi(spec);
        assert!(mgr.get_roi(&tag0).is_some());
        assert_eq!(mgr.registry().len(), 1);

        mgr.select_roi(&tag0);
        assert_eq!(mgr.selected_roi(), Some(tag0.as_str()));
        let _ = mgr.get_roi_color(&tag0);
        mgr.clear_selection();
        assert!(mgr.selected_roi().is_none());

        // Copy selected ROI width and paste centered at mouse X without width blowup
        mgr.select_roi(&tag0);
        let pasted1 = mgr.paste_roi_at(200.0, None, 20.0).unwrap();
        assert_eq!(mgr.selected_roi(), Some(pasted1.as_str()));
        assert_eq!(mgr.get_roi(&pasted1).unwrap().roi_bound, (190.0, 210.0));
        // Repeated copy-paste preserves exact width (20.0)
        let pasted2 = mgr.paste_roi_at(3.0, None, 20.0).unwrap();
        assert_eq!(mgr.get_roi(&pasted2).unwrap().roi_bound, (0.0, 20.0));

        // Overlapping ROI forms a group
        let tag1 = mgr.add_roi(NewRoi::new(45.0, 65.0));
        assert!(!mgr.groupings().is_empty());

        mgr.update_roi_bounds(&mut spectra, &tag0, (41.0, 59.0), false);
        mgr.set_roi_bound_raw(&tag0, (59.0, 41.0));
        assert_eq!(mgr.get_roi(&tag0).unwrap().roi_bound, (41.0, 59.0));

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
            y_axis: Array1::from_elem(100, 5.0),
            channels: 100,
            total_counts: 500,
            live_time: 10.0,
            real_time: Some(10.0),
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

        assert!(!mgr.get_data_from_roi(&spectra, &tag1).is_empty());
        assert!(mgr.get_data_from_spectrum(&spectra, "s1").is_some());

        mgr.remove_roi(&mut spectra, &tag0, true, false);
        mgr.clear_all(&mut spectra, false);
        assert!(mgr.registry().is_empty());

        let r = Roi {
            tag: "imported".into(),
            alias: "imported".into(),
            spectrum: String::new(),
            roi_bound: (1.0, 2.0),
            region_bound: (0.0, 3.0),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 0.0,
            live_time: 1.0,
            emission: None,
            meta: Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        mgr.load_rois(&[r]);
        assert_eq!(mgr.registry().len(), 1);
        assert!(!mgr.drain_events().is_empty());
    }

    #[test]
    fn test_roi_manager_edge_branches_and_disjoint_groups() {
        let mut mgr = RoiManager::new();
        let mut spectra = HashMap::new();

        // Missing ROI / spectrum early-return paths
        assert_eq!(mgr.get_roi_color("missing"), Color::TRANSPARENT);
        mgr.remove_roi(&mut spectra, "missing", true, false);
        mgr.update_roi_settings(&mut spectra, "missing", RoiSettingsPatch::default(), false);
        mgr.set_roi_emission(&mut spectra, "missing", None, false);
        mgr.set_roi_bound_raw("missing", (1.0, 2.0));
        mgr.on_roi_change(&mut spectra, "missing", false, false);
        mgr.refit_roi(&mut spectra, None, None, false);

        // Non-Gaussian color and disjoint group splitting
        let mut none_spec = NewRoi::new(10.0, 20.0);
        none_spec.fit_type = FitType::None;
        let t_none = mgr.add_roi(none_spec);
        assert_ne!(mgr.get_roi_color(&t_none), Color::TRANSPARENT);

        let t_far = mgr.add_roi(NewRoi::new(70.0, 80.0));
        let groups = mgr.calculate_roi_groups();
        assert_eq!(groups.len(), 2);

        // Spectrum with live_time = 0.0 exercises real_time fallback in effective_live_time
        let mut s = make_gaussian_spectrum("s_rt");
        if let Some(fg) = s.foreground.as_mut() {
            fg.live_time = 0.0;
        }
        spectra.insert("s_rt".to_string(), s);

        // Flat-zero spectrum exercises non-converged / error fit path
        let mut s_flat = Spectrum::new(100, "s_flat".to_string());
        s_flat.set_foreground(
            SpectrumData {
                y_axis: Array1::zeros(100),
                channels: 100,
                total_counts: 0,
                live_time: 10.0,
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
        spectra.insert("s_flat".to_string(), s_flat);

        // update_roi(None, None) & refit_roi(Some, Some)
        mgr.update_roi(&mut spectra, None, None, false);
        mgr.refit_roi(&mut spectra, Some("s_rt"), Some(&t_far), false);
        mgr.on_roi_change(&mut spectra, &t_far, false, false);
    }
}
