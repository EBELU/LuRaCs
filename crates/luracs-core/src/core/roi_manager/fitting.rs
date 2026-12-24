//! Nonlinear peak fitting, per-spectrum ROI evaluation, and fit result construction.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use luracs_domain::{Roi, Spectrum, SpectrumData};
use luracs_numerics::{
    BkgType, ContinuumMode, Fit, FitType, PeakFitOptions, RoiFitRequest, RoiWeighting,
    fit_roi_peaks,
};
use serde_json::{Map, Value};

use super::RoiManager;
use super::async_worker::AsyncFitJob;

struct ResultRoiContext<'ctx> {
    bkg_type: BkgType,
    fg_live_time: f64,
    fit_type: FitType,
    group_bounds: (f64, f64),
    meta_extra: &'ctx Map<String, Value>,
    spectrum_name: &'ctx str,
}

/// Spectrum axis buffers shared via `Arc<[f64]>` across all ROI groups evaluated
/// for a single spectrum in one pass (avoiding per-group `Vec<f64>` clones).
struct SharedSpectrumAxes {
    bg_live_time: Option<f64>,
    bg_y_axis: Option<Arc<[f64]>>,
    fg_live_time: f64,
    fg_y_axis: Arc<[f64]>,
    x_axis: Arc<[f64]>,
    y_eval_axis: Arc<[f64]>,
}

impl RoiManager {
    #[expect(
        clippy::too_many_arguments,
        reason = "packages shared spectrum snapshot and ROI group state for the background worker"
    )]
    fn enqueue_async_fit(
        &mut self,
        spectrum: &mut Spectrum,
        axes: &SharedSpectrumAxes,
        first: &Roi,
        tags: Vec<String>,
        bounds: Vec<(f64, f64)>,
        group_bounds: (f64, f64),
        per_counts: Vec<f64>,
        meta_data: Map<String, Value>,
        optimizer_use_chi2_weight: bool,
    ) {
        let missing_any = tags.iter().any(|tag| !spectrum.rois.contains_key(tag));
        if missing_any {
            let roi_list: Vec<&Roi> = tags
                .iter()
                .filter_map(|tag| self.roi_registry.get(tag))
                .collect();
            let unfitted = build_unfitted_results(
                &roi_list,
                &spectrum.name,
                group_bounds,
                axes.fg_live_time,
                Some(&per_counts),
                &meta_data,
            );
            self.commit_results(spectrum, unfitted);
        }

        let bkg_est_channels = usize::try_from(first.bkg_est_channels).unwrap_or(0);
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
        let group_key = tags.join("|");

        if let Some(worker) = self.async_worker.as_mut() {
            worker.submit(AsyncFitJob {
                bg_live_time: axes.bg_live_time,
                bg_y_axis: axes.bg_y_axis.as_ref().map(Arc::clone),
                bounds,
                cancel: Arc::new(AtomicBool::new(false)),
                fg_live_time: axes.fg_live_time,
                fg_y_axis: Arc::clone(&axes.fg_y_axis),
                generation: 0,
                group_bounds,
                group_key,
                meta_data,
                options,
                per_counts,
                spectrum_name: spectrum.name.clone(),
                tags,
                x_axis: Arc::clone(&axes.x_axis),
            });
        }
    }

    fn eval_meta_data(&self, optimizer_use_chi2_weight: bool) -> Map<String, Value> {
        let mut meta_data = Map::new();
        meta_data.insert(
            "background_subtracted".into(),
            Value::Bool(self.spectrum_is_bkg_sub),
        );
        meta_data.insert(
            "chi2_weighted_err".into(),
            Value::Bool(optimizer_use_chi2_weight),
        );
        meta_data
    }

    fn eval_roi(
        &mut self,
        spectrum: &mut Spectrum,
        roi_group: &HashSet<String>,
        optimizer_use_chi2_weight: bool,
        shared_axes: &mut Option<SharedSpectrumAxes>,
    ) {
        let Some(fg_ref) = spectrum.foreground.as_ref() else {
            return;
        };
        let fg_live_time = effective_live_time(fg_ref);

        let roi_list = self.sorted_group_rois(roi_group);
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
        let meta_data = self.eval_meta_data(optimizer_use_chi2_weight);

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

        if shared_axes.is_none() {
            *shared_axes = self.extract_shared_axes(spectrum, fg_live_time);
        }
        let Some(axes) = shared_axes.as_ref() else {
            return;
        };

        // Per-ROI counts.
        let per_counts: Vec<f64> = bounds
            .iter()
            .map(|&(lo, hi)| get_roi_counts(&axes.y_eval_axis, &axes.x_axis, lo, hi))
            .collect();
        let total = get_roi_counts(&axes.y_eval_axis, &axes.x_axis, group_min, group_max);

        // Fit only if there is enough signal and the user asked for one.
        // PoissonCash handles sparse trace peaks down to 8 total counts.
        let min_counts = if first.weighting == RoiWeighting::PoissonCash {
            8.0_f64
        } else {
            32.0_f64
        };
        let wants_fit = total > min_counts && fit_type != FitType::None;

        if wants_fit && self.async_worker.is_some() {
            let tags: Vec<String> = roi_list.iter().map(|roi| roi.tag.clone()).collect();
            let first_cloned = first.clone();
            self.enqueue_async_fit(
                spectrum,
                axes,
                &first_cloned,
                tags,
                bounds,
                (group_min, group_max),
                per_counts,
                meta_data,
                optimizer_use_chi2_weight,
            );
            return;
        }

        let fit_list: Vec<Option<Fit>> = if wants_fit {
            self.fit_roi_group(
                spectrum,
                axes,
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

    fn extract_shared_axes(
        &self,
        spectrum: &Spectrum,
        fg_live_time: f64,
    ) -> Option<SharedSpectrumAxes> {
        let x_axis: Arc<[f64]> = spectrum.x_axis.to_vec().into();
        let fg_y_axis: Arc<[f64]> = spectrum
            .get_foreground(false, false)
            .map_or_else(Vec::new, |arr| arr.to_vec())
            .into();
        if !self.spectrum_is_bkg_sub {
            let y_eval_axis = Arc::clone(&fg_y_axis);
            return Some(SharedSpectrumAxes {
                bg_live_time: None,
                bg_y_axis: None,
                fg_live_time,
                fg_y_axis,
                x_axis,
                y_eval_axis,
            });
        }
        let bkg_sub: Arc<[f64]> = spectrum
            .get_bkg_sub(false)?
            .iter()
            .map(|val| val * fg_live_time)
            .collect::<Vec<f64>>()
            .into();
        let bg_y_axis: Option<Arc<[f64]>> = spectrum
            .get_background(false, false)
            .map(|arr| arr.to_vec().into());
        let bg_live_time = spectrum.background.as_ref().map(effective_live_time);
        Some(SharedSpectrumAxes {
            bg_live_time,
            bg_y_axis,
            fg_live_time,
            fg_y_axis,
            x_axis,
            y_eval_axis: bkg_sub,
        })
    }

    /// Fit a merged ROI group, returning one `Option<Fit>` per bound.
    ///
    /// If the joint multi-Gaussian group fit fails, degrade gracefully by fitting
    /// every member independently instead of dropping the whole group, so one
    /// spurious or empty sub-ROI cannot discard its genuine neighbours.
    fn fit_roi_group(
        &self,
        spectrum: &Spectrum,
        axes: &SharedSpectrumAxes,
        bounds: &[(f64, f64)],
        first: &Roi,
        optimizer_use_chi2_weight: bool,
    ) -> Vec<Option<Fit>> {
        let bg = axes.bg_y_axis.as_deref().zip(axes.bg_live_time);
        let bkg_est_channels = usize::try_from(first.bkg_est_channels).unwrap_or(0);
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
                x_axis: &axes.x_axis,
                fg_counts: &axes.fg_y_axis,
                fg_live_time: axes.fg_live_time,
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

    /// Drains completed background ROI fits onto `spectra` and dispatches any
    /// throttled live-spectrum refits whose interval has elapsed.
    pub fn poll_background_fits(
        &mut self,
        spectra: &mut HashMap<String, Spectrum>,
        optimizer_use_chi2_weight: bool,
    ) {
        let completed = match self.async_worker.as_mut() {
            Some(worker) => worker.drain_completed(),
            None => return,
        };

        for outcome in completed {
            let Some(spectrum) = spectra.get_mut(&outcome.spectrum_name) else {
                continue;
            };
            let roi_list: Vec<&Roi> = outcome
                .tags
                .iter()
                .filter_map(|tag| self.roi_registry.get(tag))
                .collect();
            if roi_list.len() != outcome.tags.len() || roi_list.is_empty() {
                continue;
            }
            let results = if outcome.fit_list.len() == roi_list.len()
                && outcome.fit_list.iter().any(Option::is_some)
            {
                build_fitted_results(
                    &roi_list,
                    &spectrum.name,
                    outcome.group_bounds,
                    outcome.fg_live_time,
                    &outcome.per_counts,
                    &outcome.fit_list,
                    &outcome.meta_data,
                )
            } else {
                build_unfitted_results(
                    &roi_list,
                    &spectrum.name,
                    outcome.group_bounds,
                    outcome.fg_live_time,
                    Some(&outcome.per_counts),
                    &outcome.meta_data,
                )
            };
            self.commit_results(spectrum, results);
        }

        let due_spectra = match self.async_worker.as_mut() {
            Some(worker) => worker.take_due_live_spectra(),
            None => Vec::new(),
        };
        for name in due_spectra {
            if spectra.get(&name).is_some_and(|spec| spec.show_in_plot) {
                self.refit_roi(spectra, Some(&name), None, optimizer_use_chi2_weight);
            }
        }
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
            if self.async_worker.is_some() && !spectrum.show_in_plot {
                continue;
            }
            let mut updated: HashSet<String> = HashSet::new();
            let mut shared_axes: Option<SharedSpectrumAxes> = None;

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
                self.eval_roi(
                    spectrum,
                    &group,
                    optimizer_use_chi2_weight,
                    &mut shared_axes,
                );
            }
        }
    }

    fn sorted_group_rois(&self, roi_group: &HashSet<String>) -> Vec<&Roi> {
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
        roi_list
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

    pub(super) fn update_roi_tags(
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
            if self.async_worker.is_some() && !spectrum.show_in_plot {
                continue;
            }
            let mut updated: HashSet<String> = HashSet::new();
            let mut shared_axes: Option<SharedSpectrumAxes> = None;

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
                self.eval_roi(
                    spectrum,
                    &group,
                    optimizer_use_chi2_weight,
                    &mut shared_axes,
                );
            }
        }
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

fn get_roi_counts(y_axis: &[f64], x_axis: &[f64], lower: f64, upper: f64) -> f64 {
    x_axis
        .iter()
        .zip(y_axis.iter())
        .filter(|(x_val, _)| **x_val > lower && **x_val < upper)
        .map(|(_, y_val)| *y_val)
        .sum()
}
