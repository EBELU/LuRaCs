//! Statistical peak discriminator using valley-clipped joint Cash Poisson MLE
//! (with automatic weighted Gaussian fallback for background-subtracted spectra),
//! self-calibrated Fano/scintillation resolution corridors, Rayleigh doublet
//! rescue, and width-constrained sub-Sparrow blend splitting.

use super::cash_solver::{
    LossMode, SingleFit, fit_concave_continuum_rescue, fit_null_continuum, fit_single_gaussian,
    fit_step_continuum,
};
use super::doublets::{DoubletWindow, try_rayleigh_multiplet_rescue, try_sub_sparrow_blend_split};
use super::multiscale::CandidateRegion;
#[cfg(test)]
use super::peak_search::PeakFinderError;
use super::peak_search::{PeakFinderConfig, PeakResult, PeakRoi};
use super::resolution::{PhysicalResolution, ResolutionModel, SelfCalibratedResolution};
#[cfg(test)]
use super::signal_utils::estimate_linear_baseline;
use super::signal_utils::{
    FWHM_PER_SIGMA, compute_local_dx, estimate_skellam_fallback_variance, f64_to_usize_saturating,
    find_lld_end, has_prior_left_valley, smooth_binomial, usize_to_f64, validate_spectrum_inputs,
};
use crate::helpers::{median, searchsorted_left};

/// Maximum deviance margin by which `H0_step` (4-parameter downward `erfc` Compton edge)
/// must match or beat `H1` (5-parameter Gaussian) to reject a candidate as a pure step.
const COMPTON_STEP_MIN_MARGIN: f64 = 0.0;
const CONCAVE_MIN_BASELINE: f64 = 80.0;
const CONCAVE_MIN_REL_SLOPE: f64 = 0.45;
const CONCAVE_MIN_WINDOW_CAP_CH: f64 = 28.0;

// Concave-up (`b2 >= 0`) Compton-slope continuum rescue thresholds.
const CONCAVE_MIN_WINDOW_FLOOR_CH: f64 = 12.0;
/// Reference effective trial count `N_0` for look-elsewhere deviance scaling
/// (~1k-channel scintillator regime; `N_eff <= N_0` incurs zero trial penalty).
const LOOK_ELSEWHERE_N0: f64 = 60.0;
/// Maximum fraction of the narrower ROI allowed to overlap an already-accepted ROI.
const MAX_OVERLAP_FRACTION: f64 = 0.5;
/// Maximum allowed refined ROI width as a fraction of the full spectrum length.
const MAX_ROI_SPECTRUM_FRACTION: f64 = 0.25;

/// Minimum number of channels required in a candidate or refined ROI.
const MIN_ROI_CHANNELS: usize = 4;
/// Extra channels added to each side of `μ ± 2.5σ` (matches `NewRoi::bkg_est_channels = 3`).
const ROI_EDGE_PADDING_CHANNELS: usize = 3;
/// Half-width of refined ROI in units of fitted Gaussian `σ`.
const ROI_HALF_WIDTH_SIGMA: f64 = 2.5;
const SINGLET_HIGH_SNR_CONTRAST_BYPASS: f64 = 5.0;

// Singlet acceptance thresholds.
const SINGLET_MAX_SE_SIGMA_REL: f64 = 0.35;
const SINGLET_MIN_CONTRAST_RATIO: f64 = 0.05;
const SINGLET_MIN_SIGMA_CH: f64 = 0.60;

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

#[derive(Clone, Copy)]
struct Pass1Context<'ctx> {
    base_dc_min: f64,
    currie_min: f64,
    dx_all: &'ctx [f64],
    i_lld: usize,
    inv_var_full: Option<&'ctx [f64]>,
    is_net_or_var: bool,
    spectrum_x: &'ctx [f64],
    spectrum_y: &'ctx [f64],
    y_sm3: &'ctx [f64],
    y_sm5: &'ctx [f64],
}

#[derive(Clone, Copy)]
struct Pass2Context<'ctx> {
    base_dc_min: f64,
    currie_min: f64,
    dc_min: f64,
    i_lld: usize,
    inv_var_full: Option<&'ctx [f64]>,
    is_net_or_var: bool,
    ll_res: Option<&'ctx PhysicalResolution>,
    max_sig_ch: f64,
    spectrum_x: &'ctx [f64],
    spectrum_y: &'ctx [f64],
    split_blends: bool,
    x0: f64,
    x_span_all: f64,
    y_sm3: &'ctx [f64],
    y_sm5: &'ctx [f64],
}

#[derive(Debug, Clone, Copy)]
struct RawRoi {
    centre: usize,
    is_sub_sparrow: bool,
    left: usize,
    min_lo: Option<usize>,
    mu_x: f64,
    pair_id: Option<usize>,
    right: usize,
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

/// Deduplicate validated peaks strongest-first, construct `μ ± 2.5σ + pad` ROIs,
/// split overlapping adjacent ROIs at their valley (or midpoint for sub-Sparrow blends),
/// and enforce final bounds and overlap invariants.
fn build_and_split_rois(
    spectrum_x: &[f64],
    y_sm3: &[f64],
    validated: Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) -> Vec<(usize, usize, usize)> {
    let len = spectrum_x.len();
    let mut raw_rois = dedup_and_build_raw_rois(spectrum_x, validated, rejections);
    split_overlapping_rois(spectrum_x, y_sm3, &mut raw_rois);

    let max_width = f64_to_usize_saturating((usize_to_f64(len) * MAX_ROI_SPECTRUM_FRACTION).ceil())
        .max(MIN_ROI_CHANNELS);
    let mut accepted_fits: Vec<(usize, usize, usize)> = Vec::with_capacity(raw_rois.len());
    for roi in raw_rois {
        let (left, centre, right) = (roi.left, roi.centre, roi.right);
        let width = right.saturating_sub(left);
        if !(left < centre
            && centre < right
            && right < len
            && width >= MIN_ROI_CHANNELS
            && width <= max_width)
        {
            rejections.bad_fit = rejections.bad_fit.saturating_add(1);
            rejections.roi_bounds = rejections.roi_bounds.saturating_add(1);
            continue;
        }
        if overlaps_accepted_roi(&accepted_fits, left, right) {
            rejections.duplicate = rejections.duplicate.saturating_add(1);
            continue;
        }
        accepted_fits.push((left, centre, right));
    }
    accepted_fits
}

#[expect(
    clippy::too_many_arguments,
    reason = "Currie SNR over linear or quadratic local continuum"
)]
pub(super) fn compute_currie_snr(
    u_rel: &[f64],
    b0: f64,
    b1: f64,
    b2: f64,
    amp: f64,
    mu_u: f64,
    sig_u: f64,
    mode: LossMode<'_>,
) -> f64 {
    let sqrt_2pi = (2.0_f64 * std::f64::consts::PI).sqrt();
    let area = amp * sqrt_2pi * sig_u;
    if area <= 0.0_f64 || !area.is_finite() {
        return 0.0_f64;
    }
    let lim = 2.5_f64 * sig_u;
    match mode {
        LossMode::PoissonCash => {
            let mut bkg_sum = 0.0_f64;
            for &ui in u_rel {
                if (ui - mu_u).abs() <= lim {
                    bkg_sum += b2.mul_add(ui * ui, b1.mul_add(ui, b0)).max(0.0_f64);
                }
            }
            let var = 2.0_f64.mul_add(bkg_sum, area).max(1e-6_f64);
            area / var.sqrt()
        }
        LossMode::GaussianWls(inv_var) => {
            let mut var_pk = 0.0_f64;
            let mut n_pk = 0_usize;
            for (&ui, &iv) in u_rel.iter().zip(inv_var.iter()) {
                if (ui - mu_u).abs() <= lim {
                    var_pk += 1.0_f64 / iv.max(1e-12_f64);
                    n_pk = n_pk.saturating_add(1);
                }
            }
            let n_side = u_rel.len().saturating_sub(n_pk).max(4);
            let bkg_infl = 1.0_f64 + usize_to_f64(n_pk) / usize_to_f64(n_side);
            area / (var_pk * bkg_infl).max(1e-6_f64).sqrt()
        }
    }
}

fn dedup_and_build_raw_rois(
    spectrum_x: &[f64],
    mut validated: Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) -> Vec<RawRoi> {
    let last_idx = spectrum_x.len().saturating_sub(1);
    validated.sort_by(|lhs, rhs| rhs.score.total_cmp(&lhs.score));
    let mut kept: Vec<ValidatedPeak> = Vec::with_capacity(validated.len());
    for pk in validated {
        let is_dup = kept.iter().any(|existing| {
            if pk.pair_id.is_some() && pk.pair_id == existing.pair_id {
                return false;
            }
            let tol =
                (1.9_f64 * pk.sig_x.min(existing.sig_x)).max(2.2_f64 * pk.dx_c.min(existing.dx_c));
            (pk.mu_x - existing.mu_x).abs() <= tol
        });
        if is_dup {
            rejections.duplicate = rejections.duplicate.saturating_add(1);
        } else {
            kept.push(pk);
        }
    }
    kept.sort_by(|lhs, rhs| lhs.mu_x.total_cmp(&rhs.mu_x));

    kept.iter()
        .map(|pk| {
            let centre = searchsorted_left(spectrum_x, pk.mu_x).min(last_idx);
            let left =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(-pk.sig_x, pk.mu_x))
                    .saturating_sub(ROI_EDGE_PADDING_CHANNELS)
                    .min(centre.saturating_sub(1));
            let right =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(pk.sig_x, pk.mu_x))
                    .saturating_add(ROI_EDGE_PADDING_CHANNELS)
                    .max(centre.saturating_add(1).min(last_idx))
                    .min(last_idx);
            RawRoi {
                centre,
                is_sub_sparrow: pk.is_sub_sparrow,
                left,
                min_lo: pk.min_lo,
                mu_x: pk.mu_x,
                pair_id: pk.pair_id,
                right,
            }
        })
        .collect()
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

fn estimate_sigma_seed(y_sm: &[f64], y_sm5: &[f64], lo: usize, apex: usize, hi: usize) -> f64 {
    let foot_walk = (hi.saturating_sub(lo) / 2).clamp(15, 90);
    let l_lim = apex.saturating_sub(foot_walk).max(lo);
    let r_lim = apex.saturating_add(foot_walk).min(hi);

    let mut l_foot = apex;
    let mut l_min = y_sm5.get(apex).copied().unwrap_or(0.0_f64);
    let mut jdx = apex;
    while jdx > l_lim {
        jdx = jdx.saturating_sub(1);
        let val = y_sm5.get(jdx).copied().unwrap_or(0.0_f64);
        if val <= l_min {
            l_min = val;
            l_foot = jdx;
        } else if apex.saturating_sub(l_foot) >= 2
            && val > 2.5_f64.mul_add(l_min.abs().max(1.0_f64).sqrt(), l_min)
        {
            break;
        }
    }

    let mut r_foot = apex;
    let mut r_min = y_sm5.get(apex).copied().unwrap_or(0.0_f64);
    for (idx, &val) in y_sm5
        .iter()
        .enumerate()
        .take(r_lim.saturating_add(1))
        .skip(apex.saturating_add(1))
    {
        if val <= r_min {
            r_min = val;
            r_foot = idx;
        } else if r_foot.saturating_sub(apex) >= 2
            && val > 2.5_f64.mul_add(r_min.abs().max(1.0_f64).sqrt(), r_min)
        {
            break;
        }
    }

    let bl_idx = if l_foot < apex { l_foot } else { l_lim };
    let br_idx = if r_foot > apex { r_foot } else { r_lim };
    let base_l = y_sm.get(bl_idx).copied().unwrap_or(0.0_f64);
    let base_r = y_sm.get(br_idx).copied().unwrap_or(0.0_f64);
    let base_ap = if br_idx > bl_idx {
        let frac =
            usize_to_f64(apex.saturating_sub(bl_idx)) / usize_to_f64(br_idx.saturating_sub(bl_idx));
        frac.mul_add(base_r - base_l, base_l)
    } else {
        f64::midpoint(base_l, base_r)
    };
    let y_ap = y_sm.get(apex).copied().unwrap_or(0.0_f64);
    let half_h = 0.5_f64 * (y_ap - base_ap).max(0.5_f64);
    let mut l_hm = apex;
    while l_hm > bl_idx && y_sm.get(l_hm).copied().unwrap_or(0.0_f64) - base_ap > half_h {
        l_hm = l_hm.saturating_sub(1);
    }
    let mut r_hm = apex;
    while r_hm < br_idx && y_sm.get(r_hm).copied().unwrap_or(0.0_f64) - base_ap > half_h {
        r_hm = r_hm.saturating_add(1);
    }
    let fwhm = usize_to_f64(r_hm.saturating_sub(l_hm)).max(1.8_f64);
    let d_min = usize_to_f64(
        apex.saturating_sub(bl_idx)
            .min(br_idx.saturating_sub(apex))
            .max(1),
    );
    (fwhm.min(2.8_f64 * d_min) / FWHM_PER_SIGMA).clamp(0.75_f64, 24.0_f64)
}

fn evaluate_pass1_candidate(
    ctx: Pass1Context<'_>,
    cand: &CandidateRegion,
    u_buf: &mut Vec<f64>,
    rejections: &mut RejectionCounts,
) -> Option<EvaluatedCandidate> {
    let len = ctx.spectrum_y.len();
    if cand.left >= cand.right
        || cand.right >= len
        || cand.centre >= len
        || cand.right.saturating_sub(cand.left) < MIN_ROI_CHANNELS
    {
        rejections.sanity = rejections.sanity.saturating_add(1);
        return None;
    }

    let (lo, clipped_l, apex, hi, s_seed) = valley_clip_and_seed(
        ctx.y_sm3,
        ctx.y_sm5,
        cand.left,
        cand.centre,
        cand.right,
        cand.sigma_est,
    );
    if hi.saturating_sub(lo) < MIN_ROI_CHANNELS || apex < 4 || apex.saturating_add(3) >= len {
        rejections.sanity = rejections.sanity.saturating_add(1);
        return None;
    }
    if !ctx.is_net_or_var && apex <= ctx.i_lld.saturating_add(2) {
        rejections.sanity = rejections.sanity.saturating_add(1);
        return None;
    }

    let dx_c = ctx.dx_all.get(apex).copied().unwrap_or(1.0_f64);
    let x_ap = ctx.spectrum_x.get(apex).copied().unwrap_or(0.0_f64);
    let x_win = ctx.spectrum_x.get(lo..=hi)?;
    let yw = ctx.spectrum_y.get(lo..=hi)?;
    u_buf.clear();
    u_buf.extend(x_win.iter().map(|&xi| (xi - x_ap) / dx_c));
    let u_rel = u_buf.as_slice();
    let mode = ctx
        .inv_var_full
        .and_then(|iv| iv.get(lo..=hi))
        .map_or(LossMode::PoissonCash, LossMode::GaussianWls);

    let (_, _, c0) = fit_null_continuum(u_rel, yw, mode);
    if !c0.is_finite() || c0 < ctx.base_dc_min {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        return None;
    }

    let (Some(&u_first), Some(&u_last)) = (u_rel.first(), u_rel.last()) else {
        rejections.sanity = rejections.sanity.saturating_add(1);
        return None;
    };
    let du = (u_last - u_first).max(4.0_f64);
    let mut fit = fit_single_gaussian(
        u_rel,
        yw,
        s_seed,
        (0.50_f64, (0.42_f64 * du).max(0.6_f64)),
        mode,
    );
    if !fit.loss.is_finite() || fit.amp <= 0.0_f64 || !fit.sigma_u.is_finite() {
        rejections.fit_failed = rejections.fit_failed.saturating_add(1);
        return None;
    }

    let mut c0_eff = c0;
    let mut dc = (c0 - fit.loss).max(0.0_f64);
    let mut snr_currie = compute_currie_snr(
        u_rel,
        fit.b0,
        fit.b1,
        0.0_f64,
        fit.amp,
        fit.mu_u,
        fit.sigma_u,
        mode,
    );

    // Concave-up (`b2 >= 0`) exponential Compton-slope rescue on steep high-count slopes.
    if is_concave_continuum_eligible(mode, yw.len(), fit.sigma_u, fit.b0, fit.b1, du)
        && (dc < ctx.base_dc_min || snr_currie < ctx.currie_min)
        && let Some((c0_q, fit_q, dc_q, snr_q)) = try_concave_continuum_upgrade(
            u_rel,
            yw,
            s_seed,
            (0.50_f64, (0.40_f64 * du).max(0.6_f64)),
            dc,
        )
    {
        c0_eff = c0_q;
        fit = fit_q;
        dc = dc_q;
        snr_currie = snr_q;
    }

    let mu_x = fit.mu_u.mul_add(dx_c, x_ap);
    let sig_x = fit.sigma_u * dx_c;

    Some(EvaluatedCandidate {
        apex,
        c0: c0_eff,
        clipped_l,
        dc,
        dx_c,
        fit,
        hi,
        lo,
        mu_x,
        sig_x,
        sigma_pred: cand.sigma_pred,
        snr_currie,
    })
}

/// Test whether a candidate window with a downward left-to-right drop is explained
/// as well as or better by a 5-parameter downward `erfc` step (`H0_step`) than by
/// the 5-parameter Gaussian peak model (`H1`), rejecting pure Compton-edge artifacts.
fn is_compton_edge_step(
    u_rel: &[f64],
    yw: &[f64],
    ev: &EvaluatedCandidate,
    sigma_exp: Option<f64>,
    mode: LossMode<'_>,
) -> bool {
    let len = yw.len();
    if len < 8 {
        return false;
    }
    let edge = 3_usize.min((len / 4).max(1));
    let edge_f = usize_to_f64(edge);
    let y_lo = yw.get(..edge).unwrap_or(&[]).iter().sum::<f64>() / edge_f;
    let y_hi = yw
        .get(len.saturating_sub(edge)..)
        .unwrap_or(&[])
        .iter()
        .sum::<f64>()
        / edge_f;
    let drop_req = 3.0_f64 * y_hi.abs().max(1.0_f64).sqrt();
    if y_lo - y_hi < drop_req {
        return false;
    }

    let (Some(&u_first), Some(&u_last)) = (u_rel.first(), u_rel.last()) else {
        return false;
    };
    let du = (u_last - u_first).max(4.0_f64);
    let sigma_seed = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let Some(c_step) = fit_step_continuum(
        u_rel,
        yw,
        sigma_seed,
        (0.50_f64, (0.42_f64 * du).max(0.6_f64)),
        mode,
    ) else {
        return false;
    };
    c_step <= ev.fit.loss + COMPTON_STEP_MIN_MARGIN
}

/// Shared eligibility check for nested concave-up (`b2 >= 0`) Compton-slope continuum rescue.
#[inline]
fn is_concave_continuum_eligible(
    mode: LossMode<'_>,
    window_len: usize,
    sigma_ch: f64,
    b0: f64,
    b1: f64,
    du: f64,
) -> bool {
    let min_win = f64_to_usize_saturating(
        (3.5_f64 * sigma_ch)
            .ceil()
            .clamp(CONCAVE_MIN_WINDOW_FLOOR_CH, CONCAVE_MIN_WINDOW_CAP_CH),
    );
    mode.is_poisson()
        && window_len >= min_win
        && b0 >= CONCAVE_MIN_BASELINE
        && b1.abs() * du >= CONCAVE_MIN_REL_SLOPE * b0
}

fn is_on_lld_ramp(
    y_sm5: &[f64],
    i_lld: usize,
    ev: &EvaluatedCandidate,
    has_left_valley: bool,
) -> bool {
    if has_left_valley {
        return false;
    }
    let last_idx = y_sm5.len().saturating_sub(1);
    let near_edge =
        ev.apex.saturating_sub(i_lld) <= f64_to_usize_saturating((4.0_f64 * ev.fit.sigma_u).ceil());
    let lld_ramp_span = f64_to_usize_saturating(
        (10.0_f64 * ev.fit.sigma_u)
            .ceil()
            .clamp(25.0_f64, 120.0_f64),
    );
    let y_ap = y_sm5.get(ev.apex).copied().unwrap_or(0.0_f64);
    let on_lld_ramp = ev.apex > i_lld
        && ev.apex.saturating_sub(i_lld) <= lld_ramp_span
        && y_sm5
            .get(i_lld..ev.apex)
            .unwrap_or(&[])
            .iter()
            .copied()
            .fold(0.0_f64, f64::max)
            <= 1.15_f64 * y_ap;
    if !(near_edge || on_lld_ramp) {
        return false;
    }
    let r_end = ev
        .apex
        .saturating_add(f64_to_usize_saturating((3.5_f64 * ev.fit.sigma_u).ceil()))
        .min(last_idx);
    let right_min = if r_end > ev.apex {
        y_sm5
            .get(ev.apex.saturating_add(1)..=r_end)
            .unwrap_or(&[])
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min)
    } else {
        y_ap
    };
    right_min > 0.45_f64 * y_ap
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

fn overlaps_accepted_roi(
    accepted_fits: &[(usize, usize, usize)],
    left: usize,
    right: usize,
) -> bool {
    accepted_fits.iter().any(|&(al, _, ar)| {
        let inter = ar.min(right).saturating_sub(al.max(left));
        let min_w = ar.saturating_sub(al).min(right.saturating_sub(left)).max(1);
        (usize_to_f64(inter) / usize_to_f64(min_w)) > MAX_OVERLAP_FRACTION
    })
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

/// Re-evaluate singlet deviance on the candidate's own refined `μ ± 2.5σ + pad_ch` ROI
/// (`[l_raw..=r_raw]` clamped to `[ev.lo..=ev.hi]`) when Pass 1's initial seed window was
/// wider than the emitted ROI, so outer channels discarded from the ROI cannot artificially
/// inflate `ΔC` past `dc_min`.
fn refined_singlet_deviance(
    spectrum_x: &[f64],
    u_buf: &mut [f64],
    yw: &[f64],
    inv_var_full: Option<&[f64]>,
    ev: &EvaluatedCandidate,
    s_exp: Option<f64>,
    dc_min: f64,
) -> f64 {
    let last_idx = spectrum_x.len().saturating_sub(1);
    let c_idx = searchsorted_left(spectrum_x, ev.mu_x).min(last_idx);
    let s_ref = s_exp.unwrap_or(ev.fit.sigma_u);
    let pad_ch = ROI_EDGE_PADDING_CHANNELS.max(f64_to_usize_saturating((0.40_f64 * s_ref).ceil()));
    let l_raw = searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(-ev.sig_x, ev.mu_x))
        .saturating_sub(pad_ch)
        .min(c_idx.saturating_sub(1))
        .max(ev.lo);
    let r_raw = searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(ev.sig_x, ev.mu_x))
        .saturating_add(pad_ch)
        .max(c_idx.saturating_add(1).min(last_idx))
        .min(last_idx)
        .min(ev.hi);

    if (l_raw == ev.lo && r_raw == ev.hi) || r_raw.saturating_sub(l_raw) < MIN_ROI_CHANNELS {
        return ev.dc;
    }

    let sub_lo = l_raw.saturating_sub(ev.lo);
    let sub_hi = r_raw.saturating_sub(ev.lo);
    let Some(u_r) = u_buf.get_mut(sub_lo..=sub_hi) else {
        return ev.dc;
    };
    let Some(y_r) = yw.get(sub_lo..=sub_hi) else {
        return ev.dc;
    };
    // Re-center `u_r` in place around the midpoint of `[l_raw..=r_raw]` so `u_r[0] < 0 < u_r[last]`
    // holds even when `ev.apex` was displaced from `ev.mu_x`, preserving affine `x`-invariance.
    let (Some(&u_r_first), Some(&u_r_last)) = (u_r.first(), u_r.last()) else {
        return ev.dc;
    };
    let u_mid = f64::midpoint(u_r_first, u_r_last);
    for slot in &mut *u_r {
        *slot -= u_mid;
    }
    let mode_r = inv_var_full
        .and_then(|iv| iv.get(l_raw..=r_raw))
        .map_or(LossMode::PoissonCash, LossMode::GaussianWls);

    let (_, _, c0_r) = fit_null_continuum(u_r, y_r, mode_r);
    if !c0_r.is_finite() {
        return 0.0_f64;
    }
    let du_r = (u_r_last - u_r_first).max(4.0_f64);
    let sig_lo = 0.50_f64.max(0.5_f64 * ev.fit.sigma_u);
    let sig_hi = (1.5_f64 * ev.fit.sigma_u)
        .min((0.42_f64 * du_r).max(0.6_f64))
        .max(sig_lo);
    let fit_r = fit_single_gaussian(u_r, y_r, ev.fit.sigma_u, (sig_lo, sig_hi), mode_r);
    if !fit_r.loss.is_finite() || fit_r.amp <= 0.0_f64 || !fit_r.sigma_u.is_finite() {
        return 0.0_f64;
    }

    let mut dc_r = (c0_r - fit_r.loss).max(0.0_f64);
    if dc_r < dc_min
        && is_concave_continuum_eligible(
            mode_r,
            y_r.len(),
            ev.fit.sigma_u,
            fit_r.b0,
            fit_r.b1,
            du_r,
        )
    {
        let sig_hi_q = (1.5_f64 * ev.fit.sigma_u)
            .min((0.40_f64 * du_r).max(0.6_f64))
            .max(sig_lo);
        if let Some((_, _, dc_q, _)) =
            try_concave_continuum_upgrade(u_r, y_r, ev.fit.sigma_u, (sig_lo, sig_hi_q), dc_r)
        {
            dc_r = dc_q;
        }
    }
    dc_r
}

fn select_apex(
    y_sm: &[f64],
    left_in: usize,
    centre_in: usize,
    right_in: usize,
    sigma_hint: Option<f64>,
) -> usize {
    let len = y_sm.len();
    let last_idx = len.saturating_sub(1);
    let ap_rad = sigma_hint.map_or(3, |sig| {
        f64_to_usize_saturating((0.8_f64 * sig).ceil().max(1.0_f64))
    });
    let ap_lo = centre_in.saturating_sub(ap_rad).max(left_in);
    let ap_hi = centre_in.saturating_add(ap_rad).min(right_in).min(last_idx);
    // Only shift `apex` away from slope-invariant `centre_in` if `y_sm` has a genuine
    // interior local maximum (prevents sliding up a steep downward Compton continuum!).
    let mut apex = centre_in.clamp(left_in, right_in.min(last_idx));
    let mut best_local_max = f64::NEG_INFINITY;
    for idx in ap_lo..=ap_hi {
        if idx > 0
            && idx.saturating_add(1) < len
            && let (Some(&y_cur), Some(&y_prev), Some(&y_next)) = (
                y_sm.get(idx),
                y_sm.get(idx.saturating_sub(1)),
                y_sm.get(idx.saturating_add(1)),
            )
            && y_cur > y_prev
            && y_cur >= y_next
            && y_cur > best_local_max
        {
            best_local_max = y_cur;
            apex = idx;
        }
    }
    if sigma_hint.is_none() && !best_local_max.is_finite() {
        apex = ap_lo.saturating_add(
            y_sm.get(ap_lo..=ap_hi)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .max_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
                .map_or(0, |(off, _)| off),
        );
    }
    apex
}

fn split_overlapping_rois(spectrum_x: &[f64], y_sm3: &[f64], raw_rois: &mut [RawRoi]) {
    let last_idx = spectrum_x.len().saturating_sub(1);
    for idx in 0..raw_rois.len().saturating_sub(1) {
        let Some((roi_a, roi_b)) = raw_rois
            .get(idx)
            .copied()
            .zip(raw_rois.get(idx.saturating_add(1)).copied())
        else {
            continue;
        };
        if roi_a.right <= roi_b.left || roi_b.centre < roi_a.centre.saturating_add(2) {
            continue;
        }

        let same_sub_sparrow = roi_a.pair_id.is_some()
            && roi_a.pair_id == roi_b.pair_id
            && roi_a.is_sub_sparrow
            && roi_b.is_sub_sparrow;
        let lo_clamp = roi_a.centre.saturating_add(1);
        let hi_clamp = roi_b.centre.saturating_sub(1);
        let split_m = if same_sub_sparrow {
            searchsorted_left(spectrum_x, f64::midpoint(roi_a.mu_x, roi_b.mu_x))
                .clamp(lo_clamp, hi_clamp)
        } else {
            let valley = lo_clamp.saturating_add(
                y_sm3
                    .get(lo_clamp..roi_b.centre)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                    .min_by(|x1, x2| x1.1.total_cmp(x2.1))
                    .map_or(0, |(off, _)| off),
            );
            valley.clamp(lo_clamp, hi_clamp)
        };

        let new_r1 = split_m.saturating_add(1).min(last_idx);
        let new_l2 = split_m;
        let new_l1 = roi_a.left.min(new_r1.saturating_sub(MIN_ROI_CHANNELS));
        let new_r2 = roi_b
            .right
            .max(new_l2.saturating_add(MIN_ROI_CHANNELS).min(last_idx));
        if let Some(slot_a) = raw_rois.get_mut(idx) {
            slot_a.left = new_l1;
            slot_a.right = new_r1;
        }
        if let Some(slot_b) = raw_rois.get_mut(idx.saturating_add(1)) {
            slot_b.left = new_l2;
            slot_b.right = new_r2;
        }
    }

    // Prevent `μ - 2.5σ - 3` from extending leftward past an unaccepted spike/LLD valley
    // when no accepted left-neighbor ROI already clipped `left`.
    for idx in 0..raw_rois.len() {
        let Some(roi) = raw_rois.get(idx).copied() else {
            continue;
        };
        let prev_clear = idx
            .checked_sub(1)
            .and_then(|prev| raw_rois.get(prev))
            .is_none_or(|prev| prev.right <= roi.left);
        if let Some(lo_val) = roi.min_lo
            && lo_val > roi.left
            && lo_val < roi.centre
            && prev_clear
            && let Some(slot) = raw_rois.get_mut(idx)
        {
            slot.left = lo_val;
        }
    }
}

fn try_accept_multiplet_or_blend(
    ctx: Pass2Context<'_>,
    ev: &EvaluatedCandidate,
    win: DoubletWindow<'_>,
    sigma_exp: Option<f64>,
    next_pair_id: &mut usize,
    validated: &mut Vec<ValidatedPeak>,
) -> bool {
    let extrap_margin_ev = ctx
        .ll_res
        .map_or(0.0_f64, |model| model.extrapolation_margin(ev.mu_x));

    // Pass 2A: Resolved Rayleigh doublet / multiplet rescue (`H1 -> H2 -> H3 -> H4`).
    if let Some(rescue) =
        try_rayleigh_multiplet_rescue(win, ev, sigma_exp, extrap_margin_ev, ctx.currie_min)
    {
        let sig_ok = sigma_exp.is_none_or(|se| {
            let lo_scale = 0.48_f64 / (1.0_f64 + extrap_margin_ev);
            let hi_scale = 1.95_f64 * (1.0_f64 + extrap_margin_ev);
            let lo_c = (lo_scale * se).min(se - 0.35_f64).max(0.55_f64);
            let hi_c = (hi_scale * se).max(se + 0.85_f64);
            rescue.sigma_u >= lo_c && rescue.sigma_u <= hi_c
        });
        let score = (ev.c0 - rescue.loss).max(ev.dc);
        if sig_ok && rescue.sigma_u <= ctx.max_sig_ch && score >= ctx.dc_min {
            let pid = Some(*next_pair_id);
            *next_pair_id = next_pair_id.saturating_add(1);
            let sig_x = rescue.sigma_u * ev.dx_c;
            for (k_idx, mu_x) in rescue.centroids_x.into_iter().enumerate() {
                validated.push(ValidatedPeak {
                    dx_c: ev.dx_c,
                    is_sub_sparrow: false,
                    min_lo: (k_idx == 0 && ev.clipped_l).then_some(ev.lo),
                    mu_x,
                    pair_id: pid,
                    score,
                    sig_x,
                });
            }
            return true;
        }
    }

    let t_e = ((ev.mu_x - ctx.x0).max(0.0_f64) / ctx.x_span_all).clamp(0.0_f64, 1.0_f64);
    let y_hi = ctx.y_sm5.get(ev.hi).copied().unwrap_or(0.0_f64);
    let y_lo = ctx.y_sm5.get(ev.lo).copied().unwrap_or(0.0_f64);
    let asym_low_e_compton_tail =
        !ctx.is_net_or_var && t_e <= 0.08_f64 && y_hi > 1.35_f64 * y_lo.max(1.0_f64);

    // Pass 2B: Width-constrained sub-Sparrow blend splitting (`config.split_blends == true`).
    if ctx.split_blends
        && !asym_low_e_compton_tail
        && let Some(ll) = ctx.ll_res
        && ll.allows_sub_sparrow_split()
    {
        let sigma_exp_ll = ll.predict_sigma_ch(ev.mu_x, ev.dx_c);
        let lld_guard = f64_to_usize_saturating((5.0_f64 * sigma_exp_ll).ceil());
        if (ctx.is_net_or_var || ev.apex > ctx.i_lld.saturating_add(lld_guard))
            && let Some((df, mu1_x, mu2_x)) = try_sub_sparrow_blend_split(win, ev, sigma_exp_ll)
        {
            let score = (ev.c0 - df.loss).max(ev.dc);
            if score >= ctx.dc_min {
                let pid = Some(*next_pair_id);
                *next_pair_id = next_pair_id.saturating_add(1);
                let sig_x = df.sigma_u * ev.dx_c;
                validated.push(ValidatedPeak {
                    dx_c: ev.dx_c,
                    is_sub_sparrow: true,
                    min_lo: ev.clipped_l.then_some(ev.lo),
                    mu_x: mu1_x,
                    pair_id: pid,
                    score,
                    sig_x,
                });
                validated.push(ValidatedPeak {
                    dx_c: ev.dx_c,
                    is_sub_sparrow: true,
                    min_lo: None,
                    mu_x: mu2_x,
                    pair_id: pid,
                    score,
                    sig_x,
                });
                return true;
            }
        }
    }

    false
}

/// Attempt nested concave-up (`b2 > 0`) continuum rescue on steep high-count Compton slopes,
/// returning `(c0_q, fit_q, dc_q, snr_q)` when `dc_q > dc_cur`.
fn try_concave_continuum_upgrade(
    u_rel: &[f64],
    yw: &[f64],
    s_seed: f64,
    sig_bounds: (f64, f64),
    dc_cur: f64,
) -> Option<(f64, SingleFit, f64, f64)> {
    let (c0_q, fit_q, b2_q) = fit_concave_continuum_rescue(u_rel, yw, s_seed, sig_bounds)?;
    let dc_q = (c0_q - fit_q.loss).max(0.0_f64);
    if b2_q <= 0.0_f64 || dc_q <= dc_cur {
        return None;
    }
    let snr_q = compute_currie_snr(
        u_rel,
        fit_q.b0,
        fit_q.b1,
        b2_q,
        fit_q.amp,
        fit_q.mu_u,
        fit_q.sigma_u,
        LossMode::PoissonCash,
    );
    Some((c0_q, fit_q, dc_q, snr_q))
}

fn validate_pass2_candidate(
    ctx: Pass2Context<'_>,
    ev: &EvaluatedCandidate,
    u_buf: &mut Vec<f64>,
    next_pair_id: &mut usize,
    validated: &mut Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) {
    let has_left_valley =
        !ctx.is_net_or_var && has_prior_left_valley(ctx.y_sm5, ctx.i_lld, ev.apex);
    if !ctx.is_net_or_var && is_on_lld_ramp(ctx.y_sm5, ctx.i_lld, ev, has_left_valley) {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.lld_ramp = rejections.lld_ramp.saturating_add(1);
        return;
    }

    let sigma_exp = ctx
        .ll_res
        .map(|model| model.predict_sigma_ch(ev.mu_x, ev.dx_c))
        .or(ev.sigma_pred);

    let x_ap = ctx.spectrum_x.get(ev.apex).copied().unwrap_or(0.0_f64);
    let Some(x_win) = ctx.spectrum_x.get(ev.lo..=ev.hi) else {
        return;
    };
    let Some(yw) = ctx.spectrum_y.get(ev.lo..=ev.hi) else {
        return;
    };
    u_buf.clear();
    u_buf.extend(x_win.iter().map(|&xi| (xi - x_ap) / ev.dx_c));
    let mode = ctx
        .inv_var_full
        .and_then(|iv| iv.get(ev.lo..=ev.hi))
        .map_or(LossMode::PoissonCash, LossMode::GaussianWls);
    let win = DoubletWindow {
        mode,
        spectrum_x: ctx.spectrum_x,
        u_rel: u_buf,
        y_sm3: ctx.y_sm3,
        yw,
    };

    if try_accept_multiplet_or_blend(ctx, ev, win, sigma_exp, next_pair_id, validated) {
        return;
    }

    validate_singlet_candidate(
        ctx,
        (ev, has_left_valley),
        u_buf,
        yw,
        mode,
        validated,
        rejections,
    );
}

fn upgrade_singlet_concave_if_eligible(
    ctx: Pass2Context<'_>,
    ev: &EvaluatedCandidate,
    u_buf: &[f64],
    yw: &[f64],
    mode: LossMode<'_>,
) -> EvaluatedCandidate {
    let mut ev_singlet = *ev;
    let x_ap = ctx.spectrum_x.get(ev.apex).copied().unwrap_or(0.0_f64);
    let (Some(&u_first), Some(&u_last)) = (u_buf.first(), u_buf.last()) else {
        return ev_singlet;
    };
    let du_ev = (u_last - u_first).max(4.0_f64);
    if ev_singlet.dc < ctx.dc_min
        && ev_singlet.dc >= ctx.base_dc_min
        && ev_singlet.snr_currie >= ctx.currie_min
        && is_concave_continuum_eligible(
            mode,
            yw.len(),
            ev_singlet.fit.sigma_u,
            ev_singlet.fit.b0,
            ev_singlet.fit.b1,
            du_ev,
        )
        && let Some((c0_q, fit_q, dc_q, snr_q)) = try_concave_continuum_upgrade(
            u_buf,
            yw,
            ev_singlet.fit.sigma_u,
            (0.50_f64, (0.40_f64 * du_ev).max(0.6_f64)),
            ev_singlet.dc,
        )
    {
        ev_singlet.c0 = c0_q;
        ev_singlet.fit = fit_q;
        ev_singlet.dc = dc_q;
        ev_singlet.snr_currie = snr_q;
        ev_singlet.mu_x = fit_q.mu_u.mul_add(ev_singlet.dx_c, x_ap);
        ev_singlet.sig_x = fit_q.sigma_u * ev_singlet.dx_c;
    }
    ev_singlet
}

fn validate_singlet_candidate(
    ctx: Pass2Context<'_>,
    (ev, has_left_valley): (&EvaluatedCandidate, bool),
    u_buf: &mut [f64],
    yw: &[f64],
    mode: LossMode<'_>,
    validated: &mut Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) {
    let ev_singlet = upgrade_singlet_concave_if_eligible(ctx, ev, u_buf, yw, mode);

    let sigma_exp_singlet = ctx
        .ll_res
        .map(|model| model.predict_sigma_ch(ev_singlet.mu_x, ev_singlet.dx_c))
        .or(ev_singlet.sigma_pred);
    let t_e_singlet =
        ((ev_singlet.mu_x - ctx.x0).max(0.0_f64) / ctx.x_span_all).clamp(0.0_f64, 1.0_f64);

    let is_scint_low_e_complex = has_left_valley
        && t_e_singlet <= 0.08_f64
        && ev_singlet.dc >= 100.0_f64
        && ev_singlet.fit.se_sigma_rel <= 0.15_f64
        && ctx
            .ll_res
            .is_none_or(PhysicalResolution::allows_sub_sparrow_split);
    let extrap_margin = ctx
        .ll_res
        .map_or(0.0_f64, |model| model.extrapolation_margin(ev_singlet.mu_x));
    let corridor_ok = sigma_exp_singlet.is_none_or(|se| {
        let lo_scale = 0.48_f64 / (1.0_f64 + extrap_margin);
        let hi_scale = 1.95_f64 * (1.0_f64 + extrap_margin);
        let lo_c = (lo_scale * se).min(se - 0.35_f64).max(SINGLET_MIN_SIGMA_CH);
        let hi_c = if is_scint_low_e_complex {
            (3.5_f64 * se)
                .max(se + 0.85_f64)
                .min(0.55_f64 * ctx.max_sig_ch)
        } else {
            (hi_scale * se).max(se + 0.85_f64)
        };
        ev_singlet.fit.sigma_u >= lo_c && ev_singlet.fit.sigma_u <= hi_c
    });
    let contrast_ok = ctx.is_net_or_var
        || ev_singlet.fit.b0 <= 1.0_f64
        || ev_singlet.fit.amp >= SINGLET_MIN_CONTRAST_RATIO * ev_singlet.fit.b0
        || ev_singlet.snr_currie >= SINGLET_HIGH_SNR_CONTRAST_BYPASS;
    let x_lo = ctx
        .spectrum_x
        .get(ev_singlet.lo)
        .copied()
        .unwrap_or(f64::INFINITY);
    let x_hi = ctx
        .spectrum_x
        .get(ev_singlet.hi)
        .copied()
        .unwrap_or(f64::NEG_INFINITY);
    let bounds_ok = ev_singlet.mu_x >= x_lo && ev_singlet.mu_x <= x_hi;

    if ev_singlet.dc < ctx.dc_min {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.deviance = rejections.deviance.saturating_add(1);
    } else if ev_singlet.snr_currie < ctx.currie_min {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.currie_snr = rejections.currie_snr.saturating_add(1);
    } else if ev_singlet.fit.se_sigma_rel > SINGLET_MAX_SE_SIGMA_REL
        || ev_singlet.fit.sigma_u < SINGLET_MIN_SIGMA_CH
        || ev_singlet.fit.sigma_u > ctx.max_sig_ch
        || !corridor_ok
    {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.corridor = rejections.corridor.saturating_add(1);
    } else if !contrast_ok || !bounds_ok {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.contrast = rejections.contrast.saturating_add(1);
    } else if is_compton_edge_step(u_buf, yw, &ev_singlet, sigma_exp_singlet, mode) {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.compton_edge = rejections.compton_edge.saturating_add(1);
    } else if refined_singlet_deviance(
        ctx.spectrum_x,
        u_buf,
        yw,
        ctx.inv_var_full,
        &ev_singlet,
        sigma_exp_singlet,
        ctx.dc_min,
    ) < ctx.dc_min
    {
        rejections.bad_fit = rejections.bad_fit.saturating_add(1);
        rejections.refined_deviance = rejections.refined_deviance.saturating_add(1);
    } else {
        validated.push(ValidatedPeak {
            dx_c: ev_singlet.dx_c,
            is_sub_sparrow: false,
            min_lo: ev_singlet.clipped_l.then_some(ev_singlet.lo),
            mu_x: ev_singlet.mu_x,
            pair_id: None,
            score: ev_singlet.dc,
            sig_x: ev_singlet.sig_x,
        });
    }
}

/// Walk outward from the local apex near `centre` and clip at surrounding valleys,
/// returning `(lo, clipped_l, apex, hi, s_seed)`.
fn valley_clip_and_seed(
    y_sm3: &[f64],
    y_sm5: &[f64],
    left_in: usize,
    centre_in: usize,
    right_in: usize,
    sigma_hint: Option<f64>,
) -> (usize, bool, usize, usize, f64) {
    let last_idx = y_sm3.len().saturating_sub(1);
    let y_sm = if right_in.saturating_sub(left_in) < 20 {
        y_sm3
    } else {
        y_sm5
    };
    let apex = select_apex(y_sm, left_in, centre_in, right_in, sigma_hint);
    let y_ap = y_sm.get(apex).copied().unwrap_or(0.0_f64);
    let min_valley_dist = sigma_hint
        .map_or(2, |sig| f64_to_usize_saturating((1.4_f64 * sig).ceil()))
        .max(2);

    let (mut lo, mut clipped_l) = walk_valley_left(y_sm, apex, y_ap, left_in, min_valley_dist);
    let (mut hi, clipped_r) = walk_valley_right(y_sm, apex, y_ap, right_in, min_valley_dist);

    let s_seed = sigma_hint.unwrap_or_else(|| estimate_sigma_seed(y_sm, y_sm5, lo, apex, hi));

    let target_hw = f64_to_usize_saturating((2.8_f64 * s_seed).ceil()).saturating_add(2);
    let min_hw = f64_to_usize_saturating((2.5_f64 * s_seed).ceil()).saturating_add(2);

    if !clipped_l {
        if apex.saturating_sub(lo) < min_hw {
            let exp_l = apex.saturating_sub(target_hw);
            let (nl, ncl) = walk_valley_left(y_sm, apex, y_ap, exp_l, min_valley_dist);
            lo = nl;
            clipped_l = ncl;
        } else if apex.saturating_sub(lo) > target_hw.saturating_add(2) {
            lo = apex.saturating_sub(target_hw);
        }
    }
    if !clipped_r {
        if hi.saturating_sub(apex) < min_hw {
            let exp_r = apex.saturating_add(target_hw).min(last_idx);
            let (nr, _) = walk_valley_right(y_sm, apex, y_ap, exp_r, min_valley_dist);
            hi = nr;
        } else if hi.saturating_sub(apex) > target_hw.saturating_add(2) {
            hi = apex.saturating_add(target_hw).min(last_idx);
        }
    }

    (lo, clipped_l, apex, hi, s_seed)
}

fn walk_valley_left(
    y_sm: &[f64],
    apex: usize,
    y_ap: f64,
    lo_bound: usize,
    min_valley_dist: usize,
) -> (usize, bool) {
    let mut vmin_l = y_ap;
    let mut imin_l = apex;
    let mut rmax_l = y_ap;
    let mut rise_l = 0_usize;
    let mut found_turn_l = false;
    let mut idx = apex;
    while idx > lo_bound {
        idx = idx.saturating_sub(1);
        let yi = y_sm.get(idx).copied().unwrap_or(0.0_f64);
        if apex.saturating_sub(imin_l) < min_valley_dist {
            if yi <= vmin_l {
                vmin_l = yi;
                imin_l = idx;
                rmax_l = yi;
                rise_l = 0;
            }
            continue;
        }
        let prom = (y_ap - vmin_l).max(1.0_f64);
        let noise_step = 4.5_f64 * vmin_l.abs().max(1.0_f64).sqrt();
        let thresh_strict = vmin_l + noise_step.max(0.25_f64 * prom);
        let thresh_crest = vmin_l + noise_step.max(0.04_f64 * prom);
        if rmax_l > thresh_crest && yi < rmax_l {
            found_turn_l = true;
            break;
        }
        if yi <= vmin_l {
            vmin_l = yi;
            imin_l = idx;
            rmax_l = yi;
            rise_l = 0;
            continue;
        }
        rmax_l = rmax_l.max(yi);
        if idx == lo_bound
            && let Some(prev_idx) = idx.checked_sub(1)
            && rmax_l > thresh_crest
            && y_sm.get(prev_idx).copied().unwrap_or(rmax_l) < rmax_l
        {
            found_turn_l = true;
            break;
        }
        if yi > thresh_strict {
            rise_l = rise_l.saturating_add(1);
            if rise_l >= 2 {
                found_turn_l = true;
                break;
            }
        } else {
            rise_l = 0;
        }
    }
    let clipped_l = apex.saturating_sub(imin_l) >= min_valley_dist && found_turn_l;
    let out_l = if clipped_l { imin_l } else { lo_bound };
    (out_l, clipped_l)
}

fn walk_valley_right(
    y_sm: &[f64],
    apex: usize,
    y_ap: f64,
    hi_bound: usize,
    min_valley_dist: usize,
) -> (usize, bool) {
    let len = y_sm.len();
    let mut vmin_r = y_ap;
    let mut imin_r = apex;
    let mut rmax_r = y_ap;
    let mut rise_r = 0_usize;
    let mut found_turn_r = false;
    let hi_lim = hi_bound.min(len.saturating_sub(1));
    for (idx, &yi) in y_sm
        .iter()
        .enumerate()
        .take(hi_lim.saturating_add(1))
        .skip(apex.saturating_add(1))
    {
        if imin_r.saturating_sub(apex) < min_valley_dist {
            if yi <= vmin_r {
                vmin_r = yi;
                imin_r = idx;
                rmax_r = yi;
                rise_r = 0;
            }
            continue;
        }
        let prom = (y_ap - vmin_r).max(1.0_f64);
        let noise_step = 4.5_f64 * vmin_r.abs().max(1.0_f64).sqrt();
        let thresh_strict = vmin_r + noise_step.max(0.25_f64 * prom);
        let thresh_crest = vmin_r + noise_step.max(0.04_f64 * prom);
        if rmax_r > thresh_crest && yi < rmax_r {
            found_turn_r = true;
            break;
        }
        if yi <= vmin_r {
            vmin_r = yi;
            imin_r = idx;
            rmax_r = yi;
            rise_r = 0;
            continue;
        }
        rmax_r = rmax_r.max(yi);
        if idx == hi_lim
            && idx.saturating_add(1) < len
            && rmax_r > thresh_crest
            && y_sm.get(idx.saturating_add(1)).copied().unwrap_or(rmax_r) < rmax_r
        {
            found_turn_r = true;
            break;
        }
        if yi > thresh_strict {
            rise_r = rise_r.saturating_add(1);
            if rise_r >= 2 {
                found_turn_r = true;
                break;
            }
        } else {
            rise_r = 0;
        }
    }
    let clipped_r = imin_r.saturating_sub(apex) >= min_valley_dist && found_turn_r;
    let out_r = if clipped_r { imin_r } else { hi_lim };
    (out_r, clipped_r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_gaussian(buf: &mut [f64], mu_ch: f64, amp: f64, sig_ch: f64) {
        let center = f64_to_usize_saturating(mu_ch.round());
        let span = f64_to_usize_saturating((6.0_f64 * sig_ch).ceil());
        let lo = center.saturating_sub(span);
        let hi = center.saturating_add(span).min(buf.len().saturating_sub(1));
        for (idx, slot) in buf
            .iter_mut()
            .enumerate()
            .take(hi.saturating_add(1))
            .skip(lo)
        {
            let z_val = (usize_to_f64(idx) - mu_ch) / sig_ch;
            *slot = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *slot);
        }
    }

    fn build_16k_hpge_test_spectrum() -> (Vec<f64>, Vec<f64>, usize, f64, f64) {
        let n_hpge = 0x4000_usize; // 16,384 channels
        let x_kev: Vec<f64> = (0..n_hpge)
            .map(|idx| usize_to_f64(idx).mul_add(0.2_f64, 5.0_f64))
            .collect();
        let sig_hpge = |idx: usize| {
            9.0_f64
                .mul_add(usize_to_f64(idx) / usize_to_f64(n_hpge), 4.84_f64)
                .sqrt()
        };

        let mut y_hpge = vec![10.0_f64; n_hpge];
        if let Some(lld) = y_hpge.get_mut(..20) {
            lld.fill(0.0_f64);
        }
        for &(mu_ch, amp) in &[
            (1_500.35_f64, 450.0_f64),
            (5_000.35_f64, 420.0_f64),
            (10_500.35_f64, 380.0_f64),
            (14_500.35_f64, 350.0_f64),
        ] {
            add_gaussian(
                &mut y_hpge,
                mu_ch,
                amp,
                sig_hpge(f64_to_usize_saturating(mu_ch.round())),
            );
        }
        // Marginal bump near ch 7500 (σ ≈ 2.99 ch): ΔC ≈ 23.5 (> 20.25 base, < ~27.4 look-elsewhere)
        let bump_ch = 7_500_usize;
        let bump_mu = 7_500.35_f64;
        let s_bump = sig_hpge(bump_ch);
        add_gaussian(&mut y_hpge, bump_mu, 11.4_f64, s_bump);
        for yi in &mut y_hpge {
            *yi = yi.round();
        }
        (x_kev, y_hpge, bump_ch, bump_mu, s_bump)
    }

    #[test]
    fn compton_edge_step_null_rejects_pure_step_and_preserves_peak_on_step() {
        let len = 256_usize;
        let x_axis: Vec<f64> = (0..len).map(usize_to_f64).collect();

        // Approximate erfc-shaped downward Compton edge at ch 90 (step = 400 -> 40, sigma = 4.0)
        // plus a real photopeak sitting on a downward step at ch 180 (step = 200 -> 40, peak = 350).
        let erfc_half = |z_val: f64| -> f64 {
            0.5_f64
                * super::super::cash_solver::erfc_approx(z_val * std::f64::consts::FRAC_1_SQRT_2)
        };

        let counts: Vec<f64> = x_axis
            .iter()
            .map(|&xi| {
                let edge_step = 360.0_f64 * erfc_half((xi - 90.0_f64) / 4.0_f64);
                let peak_step = 160.0_f64 * erfc_half((xi - 180.0_f64) / 4.0_f64);
                let real_peak = 350.0_f64 * (-0.5_f64 * ((xi - 180.0_f64) / 4.0_f64).powi(2)).exp();
                (40.0_f64 + edge_step + peak_step + real_peak).round()
            })
            .collect();

        let cands = [
            // Candidate placed directly on the pure Compton-edge knee
            CandidateRegion {
                centre: 86,
                left: 72,
                right: 108,
                sigma_est: Some(4.0_f64),
                sigma_pred: Some(4.0_f64),
            },
            // Candidate on the genuine photopeak sitting atop a step
            CandidateRegion {
                centre: 180,
                left: 162,
                right: 198,
                sigma_est: Some(4.0_f64),
                sigma_pred: Some(4.0_f64),
            },
        ];

        let (accepted, _, _) =
            discriminate_candidates(&counts, &x_axis, &cands, &PeakFinderConfig::default());
        assert!(
            accepted
                .iter()
                .all(|&(_, centre, _)| centre.abs_diff(86) > 10),
            "pure Compton edge near ch 86..90 must be rejected by H0_step, got {accepted:?}"
        );
        assert!(
            accepted
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(180) <= 2),
            "genuine photopeak on a downward step at ch 180 must be preserved, got {accepted:?}"
        );
    }

    #[test]
    fn discriminator_rejects_flat_and_duplicate_candidates() {
        let x_axis: Vec<f64> = (0..100_usize)
            .map(|idx| usize_to_f64(idx).mul_add(2.0_f64, 50.0_f64))
            .collect();
        let mut counts = vec![100.0_f64; 100];
        for (idx, yi) in counts.iter_mut().enumerate() {
            let delta = usize_to_f64(idx) - 50.0_f64;
            *yi = 500.0_f64.mul_add((-0.5_f64 * delta * delta / 9.0_f64).exp(), *yi);
        }

        // Two overlapping windows around the same peak + one flat window.
        let candidates = [(35, 50, 65), (38, 50, 62), (5, 15, 25)];
        let (accepted, log) = peak_discriminator(&counts, &x_axis, &candidates).unwrap();
        assert_eq!(accepted.len(), 1);
        assert!(log.contains("Duplicate: 1"));
    }

    #[test]
    fn extrapolated_multiplet_corridor_rescues_high_energy_doublet() {
        let len = 1024_usize;
        let dx = 2.5_f64;
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| usize_to_f64(idx).mul_add(dx, 10.0_f64))
            .collect();
        let mut counts = vec![25.0_f64; len];

        let add_peak = |buf: &mut [f64], mu_ch: f64, sig_ch: f64, amp: f64| {
            for (idx, slot) in buf.iter_mut().enumerate() {
                let z_val = (usize_to_f64(idx) - mu_ch) / sig_ch;
                *slot = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *slot);
            }
        };

        // Two clean low-energy anchors establish a TwoAnchor calibration on t in [0.05, 0.16],
        // extrapolating sigma_exp ~ 2.95 ch near ch 890 while true quadratic broadening gives 6.1 ch (~2.07x).
        add_peak(&mut counts, 52.0_f64, 1.6_f64, 1400.0_f64);
        add_peak(&mut counts, 160.0_f64, 1.85_f64, 1200.0_f64);
        // Resolved Rayleigh doublet far in the high-energy extrapolation zone (ch 884 & 903, sep ~ 3.1 sigma).
        add_peak(&mut counts, 884.0_f64, 6.1_f64, 1100.0_f64);
        add_peak(&mut counts, 903.0_f64, 6.1_f64, 950.0_f64);
        for val in &mut counts {
            *val = val.round();
        }

        let regions = [
            CandidateRegion {
                centre: 52,
                left: 40,
                right: 64,
                sigma_est: Some(1.6_f64),
                sigma_pred: None,
            },
            CandidateRegion {
                centre: 160,
                left: 146,
                right: 174,
                sigma_est: Some(1.85_f64),
                sigma_pred: None,
            },
            CandidateRegion {
                centre: 884,
                left: 855,
                right: 935,
                sigma_est: Some(12.0_f64),
                sigma_pred: None,
            },
        ];
        let (accepted, log, res_opt) =
            discriminate_candidates(&counts, &x_axis, &regions, &PeakFinderConfig::default());
        let high_e_centres: Vec<usize> = accepted
            .iter()
            .map(|&(_, centre, _)| centre)
            .filter(|&centre| centre > 800)
            .collect();
        assert_eq!(
            high_e_centres.len(),
            2,
            "expected both extrapolated high-energy doublet components rescued, got {high_e_centres:?} (all={accepted:?}, res={res_opt:?}, log={log})"
        );
    }

    #[test]
    fn linear_baseline_recovers_exact_slope_and_intercept() {
        let x_axis: Vec<f64> = (0..20_usize)
            .map(|idx| usize_to_f64(idx).mul_add(2.0_f64, 100.0_f64))
            .collect();
        let counts: Vec<f64> = x_axis
            .iter()
            .map(|&xi| 1.5_f64.mul_add(xi, 40.0_f64))
            .collect();
        let (slope, intercept) = estimate_linear_baseline(&x_axis, &counts);
        assert!((slope - 1.5_f64).abs() < 1e-10_f64);
        assert!((intercept - 40.0_f64).abs() < 1e-10_f64);
    }

    #[test]
    fn look_elsewhere_neff_suppresses_marginal_16k_hpge_bump_with_scale_invariance() {
        use super::super::peak_search::{PeakFinderConfig, find_peaks_with_config};

        let (x_kev, y_hpge, bump_ch, bump_mu, s_bump) = build_16k_hpge_test_spectrum();
        let cfg_default = PeakFinderConfig::default();
        let res_4 = find_peaks_with_config(&y_hpge, &x_kev, &cfg_default).unwrap();
        assert_eq!(
            res_4.peaks.len(),
            4,
            "expected look-elsewhere N_eff gate to suppress marginal ΔC~23.5 bump at s=4.0, got {:?}",
            res_4.peaks
        );
        assert!(
            res_4
                .peaks
                .iter()
                .all(|&(_, centre, _)| centre.abs_diff(bump_ch) > 25),
            "marginal bump near ch {bump_ch} should be suppressed at s=4.0: {:?}",
            res_4.peaks
        );

        let cfg_low = PeakFinderConfig {
            sensitivity_sigma: 3.2_f64,
            ..PeakFinderConfig::default()
        };
        let res_32 = find_peaks_with_config(&y_hpge, &x_kev, &cfg_low).unwrap();
        assert_eq!(
            res_32.peaks.len(),
            5,
            "expected lowered sensitivity_sigma=3.2 to recover ch {bump_ch} bump, got {:?}",
            res_32.peaks
        );
        assert!(
            res_32
                .peaks
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(bump_ch) <= 2),
            "expected ch {bump_ch} bump when sensitivity_sigma=3.2, got {:?}",
            res_32.peaks
        );

        let x_ev: Vec<f64> = x_kev.iter().map(|&val| val * 1_000.0_f64).collect();
        let x_mev: Vec<f64> = x_kev.iter().map(|&val| val * 1e-3_f64).collect();
        let x_uncal: Vec<f64> = (0..x_kev.len()).map(usize_to_f64).collect();
        let x_shift: Vec<f64> = x_kev.iter().map(|&val| val - 800.0_f64).collect();
        for x_alt in [&x_ev, &x_mev, &x_uncal, &x_shift] {
            assert_eq!(
                find_peaks_with_config(&y_hpge, x_alt, &cfg_default)
                    .unwrap()
                    .peaks,
                res_4.peaks,
                "s=4.0 ROI tuples must be invariant across x-axis scale/offset"
            );
            assert_eq!(
                find_peaks_with_config(&y_hpge, x_alt, &cfg_low)
                    .unwrap()
                    .peaks,
                res_32.peaks,
                "s=3.2 ROI tuples must be invariant across x-axis scale/offset"
            );
        }

        verify_neff_short_and_sparse_regimes(&x_kev, bump_mu, s_bump);
    }

    #[test]
    fn pass2_concave_continuum_rescue_recovers_steep_slope_peak_in_neff_gap() {
        let len = 0x4000_usize; // 16,384 channels
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| usize_to_f64(idx).mul_add(0.2_f64, 5.0_f64))
            .collect();
        let mut counts = vec![20.0_f64; len];
        if let Some(lld) = counts.get_mut(..15) {
            lld.fill(0.0_f64);
        }
        for (idx, slot) in counts.iter_mut().enumerate().skip(15) {
            let dist = usize_to_f64(idx.saturating_sub(15));
            *slot = 12_000.0_f64.mul_add((-dist / 22.0_f64).exp(), *slot);
        }
        for &(mu_ch, amp, sig) in &[
            (55.35_f64, 415.0_f64, 4.0_f64),
            (1_500.35_f64, 500.0_f64, 4.0_f64),
            (6_000.35_f64, 450.0_f64, 4.5_f64),
            (12_000.35_f64, 400.0_f64, 5.0_f64),
        ] {
            add_gaussian(&mut counts, mu_ch, amp, sig);
        }
        for yi in &mut counts {
            *yi = yi.round();
        }

        let cands = [
            CandidateRegion {
                centre: 55,
                left: 42,
                right: 68,
                sigma_est: Some(4.0_f64),
                sigma_pred: Some(4.0_f64),
            },
            CandidateRegion {
                centre: 1_500,
                left: 1_485,
                right: 1_515,
                sigma_est: Some(4.0_f64),
                sigma_pred: Some(4.0_f64),
            },
            CandidateRegion {
                centre: 6_000,
                left: 5_984,
                right: 6_016,
                sigma_est: Some(4.5_f64),
                sigma_pred: Some(4.5_f64),
            },
            CandidateRegion {
                centre: 12_000,
                left: 11_982,
                right: 12_018,
                sigma_est: Some(5.0_f64),
                sigma_pred: Some(5.0_f64),
            },
        ];
        let (accepted, _, _) =
            discriminate_candidates(&counts, &x_axis, &cands, &PeakFinderConfig::default());
        assert!(
            accepted
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(55) <= 2),
            "expected Pass-2 concave continuum rescue to recover ch 55 peak in [base_dc_min, dc_min) gap, got {accepted:?}"
        );
    }

    #[test]
    fn peak_discriminator_validates_nan_length_and_monotonicity() {
        let x_axis: Vec<f64> = (0..64_usize).map(usize_to_f64).collect();
        let counts = vec![50.0_f64; 64];
        let cands = [(15, 30, 45)];

        let x_short = x_axis.get(..63).ok_or("x_short out of bounds").unwrap();
        assert_eq!(
            peak_discriminator(&counts, x_short, &cands),
            Err(PeakFinderError::LengthMismatch {
                x_len: 63,
                y_len: 64,
            })
        );

        let mut x_nan = x_axis.clone();
        if let Some(slot) = x_nan.get_mut(30) {
            *slot = f64::NAN;
        }
        assert_eq!(
            peak_discriminator(&counts, &x_nan, &cands),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_x",
            })
        );

        let mut y_inf = counts.clone();
        if let Some(slot) = y_inf.get_mut(30) {
            *slot = f64::INFINITY;
        }
        assert_eq!(
            peak_discriminator(&y_inf, &x_axis, &cands),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_y",
            })
        );

        let mut x_dup = x_axis;
        let v29 = x_dup.get(29).copied().expect("x_dup missing index 29");
        if let Some(slot) = x_dup.get_mut(30) {
            *slot = v29;
        }
        assert_eq!(
            peak_discriminator(&counts, &x_dup, &cands),
            Err(PeakFinderError::NonMonotonicX)
        );
    }

    #[test]
    fn refined_deviance_recenters_offset_apex_and_preserves_broad_scintillator_sidebands() {
        use super::super::peak_search::{PeakFinderConfig, find_peaks_with_config};

        let n1 = 1_000_usize;
        let x1: Vec<f64> = (0..n1)
            .map(|idx| usize_to_f64(idx).mul_add(1.5_f64, 10.0_f64))
            .collect();
        let mut y1 = vec![20.0_f64; n1];
        for (idx, val) in [(504, 22.0_f64), (505, 24.0_f64), (506, 22.0_f64)] {
            if let Some(slot) = y1.get_mut(idx) {
                *slot = val;
            }
        }
        for (idx, slot) in y1.iter_mut().enumerate().take(528).skip(508) {
            let z_val = (usize_to_f64(idx) - 518.0_f64) / 1.6_f64;
            *slot = 42.0_f64
                .mul_add((-0.5_f64 * z_val * z_val).exp(), *slot)
                .round();
        }
        let offset_cand = [CandidateRegion {
            centre: 505,
            left: 490,
            right: 535,
            sigma_est: Some(7.0_f64),
            sigma_pred: None,
        }];
        let (accepted, _, _) =
            discriminate_candidates(&y1, &x1, &offset_cand, &PeakFinderConfig::default());
        assert_eq!(
            accepted.len(),
            1,
            "8σ peak at ch 518 with offset apex ch 505 must be accepted, got {accepted:?}"
        );
        assert!(accepted.first().unwrap().1.abs_diff(518) <= 1);

        let n2 = 1_024_usize;
        let x2: Vec<f64> = (0..n2)
            .map(|idx| usize_to_f64(idx).mul_add(3.0_f64, 5.0_f64))
            .collect();
        let mut y2 = vec![20.0_f64; n2];
        if let Some(lld) = y2.get_mut(..8) {
            lld.fill(0.0_f64);
        }
        for &(mu_ch, amp, sig) in &[
            (90.0_f64, 550.0_f64, 6.5_f64),
            (280.0_f64, 480.0_f64, 9.5_f64),
            (540.0_f64, 420.0_f64, 12.5_f64),
            (850.0_f64, 6.6_f64, 15.5_f64),
        ] {
            add_gaussian(&mut y2, mu_ch, amp, sig);
        }
        for yi in &mut y2 {
            *yi = yi.round();
        }
        let res_broad = find_peaks_with_config(&y2, &x2, &PeakFinderConfig::default()).unwrap();
        assert!(
            res_broad
                .peaks
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(850) <= 3),
            "expected broad σ=15.5 ch peak at ch 850 on N_eff<=60 scintillator to be retained, got {:?}",
            res_broad.peaks
        );
    }

    fn verify_neff_short_and_sparse_regimes(x_kev: &[f64], bump_mu: f64, s_bump: f64) {
        use super::super::peak_search::find_peaks_with_config;

        let cfg_default = PeakFinderConfig::default();
        let n_scint = 512_usize;
        let x_scint: Vec<f64> = (0..n_scint)
            .map(|idx| usize_to_f64(idx).mul_add(3.0_f64, 10.0_f64))
            .collect();
        let mut y_scint = vec![10.0_f64; n_scint];
        if let Some(lld) = y_scint.get_mut(..8) {
            lld.fill(0.0_f64);
        }
        for &(mu_ch, amp, sig) in &[
            (60.0_f64, 500.0_f64, 4.2_f64),
            (160.0_f64, 460.0_f64, 4.8_f64),
            (360.0_f64, 420.0_f64, 5.6_f64),
            (450.0_f64, 390.0_f64, 6.0_f64),
            (255.0_f64, 8.8_f64, 5.2_f64),
        ] {
            add_gaussian(&mut y_scint, mu_ch, amp, sig);
        }
        for yi in &mut y_scint {
            *yi = yi.round();
        }
        let res_scint = find_peaks_with_config(&y_scint, &x_scint, &cfg_default).unwrap();
        assert_eq!(
            res_scint.peaks.len(),
            5,
            "expected short broad-peak spectrum (N_eff <= 60) to retain ΔC~23-25 peak at s=4.0, got {:?}",
            res_scint.peaks
        );
        assert!(
            res_scint
                .peaks
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(255) <= 2),
            "expected ch 255 marginal peak to pass on N_eff <= 60 scintillator spectrum: {:?}",
            res_scint.peaks
        );

        let n_hpge = x_kev.len();
        let mut y_single_anchor = vec![10.0_f64; n_hpge];
        if let Some(lld) = y_single_anchor.get_mut(..20) {
            lld.fill(0.0_f64);
        }
        add_gaussian(&mut y_single_anchor, bump_mu, 11.4_f64, s_bump);
        let mut y_zero_anchor = y_single_anchor.clone();
        for yi in &mut y_zero_anchor {
            *yi = yi.round();
        }
        assert_eq!(
            find_peaks_with_config(&y_zero_anchor, x_kev, &cfg_default)
                .unwrap()
                .peaks,
            Vec::new(),
            "zero-anchor 16k prior must also suppress marginal ΔC~23.5 noise bump at s=4.0"
        );

        let s_anchor = 9.0_f64
            .mul_add(10_500.0_f64 / usize_to_f64(n_hpge), 4.84_f64)
            .sqrt();
        add_gaussian(&mut y_single_anchor, 10_500.35_f64, 380.0_f64, s_anchor);
        for yi in &mut y_single_anchor {
            *yi = yi.round();
        }
        let res_1a = find_peaks_with_config(&y_single_anchor, x_kev, &cfg_default).unwrap();
        assert_eq!(
            res_1a.peaks.len(),
            1,
            "single-anchor 16k spectrum must keep only the anchor"
        );
    }
}
