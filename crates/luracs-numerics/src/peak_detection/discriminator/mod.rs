//! Statistical peak discriminator using valley-clipped joint Cash Poisson MLE
//! (with automatic weighted Gaussian fallback for background-subtracted spectra),
//! self-calibrated Fano/scintillation resolution corridors, Rayleigh doublet
//! rescue, and width-constrained sub-Sparrow blend splitting.

mod pass1;
mod pass2;
mod roi;
mod valley;

#[cfg(test)]
mod tests;

use super::cash_solver::SingleFit;
use super::multiscale::CandidateRegion;
use super::peak_search::{PeakFinderConfig, PeakResult, PeakRoi};
use super::resolution::{ResolutionModel, SelfCalibratedResolution};
use super::signal_utils::{
    compute_local_dx, estimate_skellam_fallback_variance, find_lld_end, smooth_binomial,
    usize_to_f64, validate_spectrum_inputs,
};
use crate::helpers::median;

pub(super) use pass1::compute_currie_snr;
use pass1::{Pass1Context, evaluate_pass1_candidate};
use pass2::{Pass2Context, validate_pass2_candidate};
use roi::build_and_split_rois;

/// Reference effective trial count `N_0` for look-elsewhere deviance scaling
/// (~1k-channel scintillator regime; `N_eff <= N_0` incurs zero trial penalty).
const LOOK_ELSEWHERE_N0: f64 = 60.0;

/// Minimum number of channels required in a candidate or refined ROI.
const MIN_ROI_CHANNELS: usize = 4;
/// Extra channels added to each side of `μ ± 2.5σ` (matches `NewRoi::bkg_est_channels = 3`).
const ROI_EDGE_PADDING_CHANNELS: usize = 3;
/// Half-width of refined ROI in units of fitted Gaussian `σ`.
const ROI_HALF_WIDTH_SIGMA: f64 = 2.5;

#[derive(Debug, Clone, Copy)]
pub(super) struct EvaluatedCandidate {
    pub apex: usize,
    pub c0: f64,
    pub clipped_l: bool,
    pub dc: f64,
    pub dx_c: f64,
    pub fit: SingleFit,
    pub hi: usize,
    pub lo: usize,
    pub mu_x: f64,
    pub sig_x: f64,
    pub sigma_pred: Option<f64>,
    pub snr_currie: f64,
}

#[derive(Default)]
struct RejectionCounts {
    bad_fit: usize,
    compton_edge: usize,
    contrast: usize,
    corridor: usize,
    currie_snr: usize,
    deviance: usize,
    duplicate: usize,
    fit_failed: usize,
    lld_ramp: usize,
    refined_deviance: usize,
    roi_bounds: usize,
    sanity: usize,
}

#[derive(Debug, Clone, Copy)]
struct ValidatedPeak {
    dx_c: f64,
    is_sub_sparrow: bool,
    min_lo: Option<usize>,
    mu_x: f64,
    pair_id: Option<usize>,
    score: f64,
    sig_x: f64,
}

impl RejectionCounts {
    fn format_summary(&self, total_candidates: usize, accepted: usize) -> String {
        format!(
            "\n--- Peak Search ---\n\
             Peak Candidates: {total_candidates}\n\
             Accepted: {accepted}\n\
             Rejections by criteria:\n\
             \x20 Sanity Check: {}\n\
             \x20 Fit Failed: {}\n\
             \x20 Bad Fit: {}\n\
             \x20 Duplicate: {}",
            self.sanity, self.fit_failed, self.bad_fit, self.duplicate,
        )
    }
}

fn build_inv_var_full(
    spectrum_y: &[f64],
    y_sm3: &[f64],
    variance: Option<&[f64]>,
    is_net_or_var: bool,
) -> Option<Vec<f64>> {
    let len = spectrum_y.len();
    is_net_or_var.then(|| match variance {
        Some(var_slice) if var_slice.len() == len => var_slice
            .iter()
            .map(|&vi| {
                1.0_f64
                    / if vi.is_finite() {
                        vi.max(1e-6_f64)
                    } else {
                        1.0_f64
                    }
            })
            .collect(),
        _ => estimate_skellam_fallback_variance(spectrum_y, y_sm3)
            .into_iter()
            .map(|val| 1.0_f64 / val.max(1e-6_f64))
            .collect(),
    })
}

/// Internal entry point accepting full [`CandidateRegion`] metadata and [`PeakFinderConfig`].
pub(super) fn discriminate_candidates(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    candidates: &[CandidateRegion],
    config: &PeakFinderConfig<'_>,
) -> (
    Vec<(usize, usize, usize)>,
    String,
    Option<SelfCalibratedResolution>,
) {
    let len = spectrum_y.len();
    let mut rejections = RejectionCounts::default();
    if len < MIN_ROI_CHANNELS
        || validate_spectrum_inputs(spectrum_y, spectrum_x, config.variance).is_err()
    {
        rejections.sanity = candidates.len();
        let log = rejections.format_summary(candidates.len(), 0);
        return (Vec::new(), log, None);
    }

    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&val| val < 0.0_f64);
    let y_sm3 = smooth_binomial(spectrum_y, 1);
    let y_sm5 = smooth_binomial(spectrum_y, 2);
    let inv_var_full = build_inv_var_full(spectrum_y, &y_sm3, config.variance, is_net_or_var);

    let sens = if config.sensitivity_sigma.is_finite() {
        config.sensitivity_sigma.max(1.5_f64)
    } else {
        4.0_f64
    };
    let base_dc_min = (sens + 0.5_f64).powi(2).max(12.0_f64);
    let currie_min = (sens + 0.2_f64).max(2.5_f64);

    let dx_all = compute_local_dx(spectrum_x);
    let dx_med = median(&dx_all).max(1e-12_f64);
    let i_lld = find_lld_end(spectrum_y, !is_net_or_var);
    let x0 = spectrum_x
        .get(i_lld.min(len.saturating_sub(1)))
        .copied()
        .unwrap_or(0.0_f64);

    let p1_ctx = Pass1Context {
        base_dc_min,
        currie_min,
        dx_all: &dx_all,
        i_lld,
        inv_var_full: inv_var_full.as_deref(),
        is_net_or_var,
        spectrum_x,
        spectrum_y,
        y_sm3: &y_sm3,
        y_sm5: &y_sm5,
    };
    let mut u_buf: Vec<f64> = Vec::with_capacity(64);
    let mut evals: Vec<EvaluatedCandidate> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        if let Some(ev) = evaluate_pass1_candidate(p1_ctx, cand, &mut u_buf, &mut rejections) {
            evals.push(ev);
        }
    }

    // INVARIANT: Under Wilks' theorem, adding `2 * ln(max(N_eff / N_0, 1))` to the
    // base Cash deviance threshold keeps the family-wise false-positive rate constant
    // across 1k–16k channel spectra while incurring zero penalty for `N_eff <= N_0`.
    let x_max = spectrum_x.last().copied().unwrap_or(x0);
    let x_span_all = (x_max - x0).abs().max(1e-12_f64);
    let max_sig_ch = (0.03_f64 * usize_to_f64(len)).clamp(8.0_f64, 32.0_f64);
    let res_model =
        ResolutionModel::from_anchors(&evals, x0, x_max, dx_med, i_lld, len, max_sig_ch);
    let n_eff = res_model.effective_trials(spectrum_x, &dx_all, i_lld);
    let dc_min = 2.0_f64.mul_add((n_eff / LOOK_ELSEWHERE_N0).max(1.0_f64).ln(), base_dc_min);
    let ll_res = res_model.calibrated();

    tracing::debug!(
        n_eff,
        base_dc_min,
        dc_min,
        i_lld,
        n_channels = len,
        "Computed look-elsewhere deviance gate"
    );

    let p2_ctx = Pass2Context {
        base_dc_min,
        currie_min,
        dc_min,
        i_lld,
        inv_var_full: inv_var_full.as_deref(),
        is_net_or_var,
        ll_res,
        max_sig_ch,
        spectrum_x,
        spectrum_y,
        split_blends: config.split_blends,
        x0,
        x_span_all,
        y_sm3: &y_sm3,
        y_sm5: &y_sm5,
    };
    let mut validated: Vec<ValidatedPeak> = Vec::with_capacity(evals.len().saturating_add(4));
    let mut next_pair_id = 1_usize;
    for ev in &evals {
        validate_pass2_candidate(
            p2_ctx,
            ev,
            &mut u_buf,
            &mut next_pair_id,
            &mut validated,
            &mut rejections,
        );
    }

    let accepted_fits = build_and_split_rois(spectrum_x, &y_sm3, validated, &mut rejections);
    log_discrimination_telemetry(&rejections, candidates.len(), accepted_fits.len());

    let log_info = rejections.format_summary(candidates.len(), accepted_fits.len());
    let resolution_summary = res_model.to_public_summary(n_eff);
    (accepted_fits, log_info, Some(resolution_summary))
}

fn log_discrimination_telemetry(
    rejections: &RejectionCounts,
    total_candidates: usize,
    accepted: usize,
) {
    tracing::debug!(
        candidates = total_candidates,
        accepted,
        rejected_sanity = rejections.sanity,
        rejected_fit_failed = rejections.fit_failed,
        rejected_bad_fit = rejections.bad_fit,
        rejected_duplicate = rejections.duplicate,
        rejected_lld_ramp = rejections.lld_ramp,
        rejected_deviance = rejections.deviance,
        rejected_currie_snr = rejections.currie_snr,
        rejected_corridor = rejections.corridor,
        rejected_contrast = rejections.contrast,
        rejected_compton_edge = rejections.compton_edge,
        rejected_refined_deviance = rejections.refined_deviance,
        rejected_roi_bounds = rejections.roi_bounds,
        "Peak discrimination completed"
    );
}

/// Validates candidate `(left, centre, right)` ROIs using joint Cash Poisson MLE.
///
/// Applies detector resolution gating, Rayleigh/sub-Sparrow doublet rescue, and
/// `μ ± 2.5σ + 3 ch` ROI refinement, returning `(accepted_rois, summary_log)`.
///
/// # Errors
///
/// Returns [`super::PeakFinderError`] if `spectrum_y` and `spectrum_x`
/// differ in length, contain non-finite values, or have a non-monotonic `spectrum_x`.
pub fn peak_discriminator(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    peak_candidates: &[PeakRoi],
) -> PeakResult<(Vec<PeakRoi>, String)> {
    validate_spectrum_inputs(spectrum_y, spectrum_x, None)?;
    let regions: Vec<CandidateRegion> = peak_candidates
        .iter()
        .map(|&(left, centre, right)| CandidateRegion {
            centre,
            left,
            right,
            sigma_est: None,
            sigma_pred: None,
        })
        .collect();
    let (accepted, log_info, _) = discriminate_candidates(
        spectrum_y,
        spectrum_x,
        &regions,
        &PeakFinderConfig::default(),
    );
    Ok((accepted, log_info))
}
