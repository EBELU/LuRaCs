//! Intrinsic efficiency calculations, solid angle propagation, curve fitting,
//! and plot rebuilding.

use std::f64::consts::PI;

use iridium::Uncertain;
use iridium::kinetics::{decay_activity_uncertain, integrated_decays_uncertain};
use luracs_core::{
    fit_efficiency_curve_with_band, fit_efficiency_pspline, fit_efficiency_pspline_auto,
};
use luracs_egui_kit::chrome::StatusLevel;
use luracs_numerics::EfficiencySignature;
use luracs_numerics::calibration::physics_models::efficiency::lookup as lookup_efficiency;
use rsplot::Marker;

use super::EfficiencyWindow;
use super::model::{EfficiencySource, PeakRow, nuclides_match};

impl EfficiencyWindow {
    pub(super) fn calculate(&mut self, peaks: &[PeakRow]) {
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
            marker.color = self.palette.data_point;
            plot.add_marker_data(&marker);
        }

        if let Some(ps) = &self.pspline_fit {
            plot.add_curve(
                &ps.eval_energies,
                &ps.eval_efficiencies,
                self.palette.fit_curve,
            );
            if let Some(band) = &self.fit_band {
                let band_color = crate::ToolPlotPalette::with_alpha(self.palette.fit_curve, 96);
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
            plot.add_curve(&xs, &fy, self.palette.fit_curve);
            if let Some(band) = &self.fit_band {
                let band_color = crate::ToolPlotPalette::with_alpha(self.palette.fit_curve, 96);
                plot.add_curve(&band.x, &band.lower, band_color);
                plot.add_curve(&band.x, &band.upper, band_color);
            }
            if let Some(pband) = &self.prediction_band {
                let pband_color =
                    crate::ToolPlotPalette::with_alpha(self.palette.prediction_band, 65);
                plot.add_curve(&pband.x, &pband.lower, pband_color);
                plot.add_curve(&pband.x, &pband.upper, pband_color);
            }
        }
        plot.set_auto_reset_zoom(true);
    }

    pub(super) fn recompute_all_auto_solid_angles(&mut self) {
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
}

/// Computes intrinsic peak efficiency and its 1-sigma uncertainty.
///
/// Uses `int_eff = (cps * measurement_duration_s) / (solid_angle * yield_frac * decays_during_measurement)`,
/// where `cps` is net peak counts per live second (`CountField::Net` with `cps = true`),
/// so `cps * measurement_duration_s` accounts for dead time when `real_time != live_time`.
pub(super) fn compute_point_efficiency(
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
pub(super) fn compute_solid_angle(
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
