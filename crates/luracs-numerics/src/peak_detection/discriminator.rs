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
use super::peak_search::{PeakFinderConfig, PeakResult, PeakRoi};
use super::resolution::{PhysicalResolution, ResolutionModel, SelfCalibratedResolution};
use super::signal_utils::{
    FWHM_PER_SIGMA, compute_local_dx, estimate_skellam_fallback_variance, find_lld_end,
    has_prior_left_valley, smooth_binomial, validate_spectrum_inputs,
};
use crate::helpers::{median, searchsorted_left};

#[cfg(test)]
use super::signal_utils::estimate_linear_baseline;

/// Minimum number of channels required in a candidate or refined ROI.
const MIN_ROI_CHANNELS: usize = 4;
/// Maximum allowed refined ROI width as a fraction of the full spectrum length.
const MAX_ROI_SPECTRUM_FRACTION: f64 = 0.25;
/// Half-width of refined ROI in units of fitted Gaussian `σ`.
const ROI_HALF_WIDTH_SIGMA: f64 = 2.5;
/// Extra channels added to each side of `μ ± 2.5σ` (matches `NewRoi::bkg_est_channels = 3`).
const ROI_EDGE_PADDING_CHANNELS: usize = 3;
/// Maximum fraction of the narrower ROI allowed to overlap an already-accepted ROI.
const MAX_OVERLAP_FRACTION: f64 = 0.5;
/// Reference effective trial count `N_0` for look-elsewhere deviance scaling
/// (~1k-channel scintillator regime; `N_eff <= N_0` incurs zero trial penalty).
const LOOK_ELSEWHERE_N0: f64 = 60.0;

// Concave-up (`b2 >= 0`) Compton-slope continuum rescue thresholds.
const CONCAVE_MIN_WINDOW_FLOOR_CH: f64 = 12.0;
const CONCAVE_MIN_WINDOW_CAP_CH: f64 = 28.0;
const CONCAVE_MIN_BASELINE: f64 = 80.0;
const CONCAVE_MIN_REL_SLOPE: f64 = 0.45;

// Singlet acceptance thresholds.
const SINGLET_MAX_SE_SIGMA_REL: f64 = 0.35;
const SINGLET_MIN_SIGMA_CH: f64 = 0.60;
const SINGLET_MIN_CONTRAST_RATIO: f64 = 0.05;
const SINGLET_HIGH_SNR_CONTRAST_BYPASS: f64 = 5.0;
/// Maximum deviance margin by which `H0_step` (4-parameter downward `erfc` Compton edge)
/// must match or beat `H1` (5-parameter Gaussian) to reject a candidate as a pure step.
const COMPTON_STEP_MIN_MARGIN: f64 = 0.0;

#[derive(Default)]
struct RejectionCounts {
    sanity: usize,
    fit_failed: usize,
    bad_fit: usize,
    duplicate: usize,
    // Granular breakdown of `bad_fit` for structured telemetry.
    lld_ramp: usize,
    deviance: usize,
    currie_snr: usize,
    corridor: usize,
    contrast: usize,
    compton_edge: usize,
    refined_deviance: usize,
    roi_bounds: usize,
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

#[derive(Debug, Clone, Copy)]
pub(super) struct EvaluatedCandidate {
    pub lo: usize,
    pub clipped_l: bool,
    pub apex: usize,
    pub hi: usize,
    pub dx_c: f64,
    pub fit: SingleFit,
    pub c0: f64,
    pub dc: f64,
    pub snr_currie: f64,
    pub mu_x: f64,
    pub sig_x: f64,
    pub sigma_pred: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct ValidatedPeak {
    score: f64,
    mu_x: f64,
    sig_x: f64,
    dx_c: f64,
    pair_id: Option<usize>,
    is_sub_sparrow: bool,
    min_lo: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct RawRoi {
    left: usize,
    centre: usize,
    right: usize,
    pair_id: Option<usize>,
    is_sub_sparrow: bool,
    mu_x: f64,
    min_lo: Option<usize>,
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
    let n = y_sm3.len();
    let y_sm = if right_in.saturating_sub(left_in) < 20 {
        y_sm3
    } else {
        y_sm5
    };

    let ap_rad = sigma_hint.map_or(3, |s| (0.8 * s).ceil().max(1.0) as usize);
    let ap_lo = centre_in.saturating_sub(ap_rad).max(left_in);
    let ap_hi = (centre_in + ap_rad).min(right_in).min(n - 1);
    // Only shift `apex` away from slope-invariant `centre_in` if `y_sm` has a genuine
    // interior local maximum (prevents sliding up a steep downward Compton continuum!).
    let mut apex = centre_in.clamp(left_in, right_in.min(n - 1));
    let mut best_local_max = f64::NEG_INFINITY;
    for idx in ap_lo..=ap_hi {
        if idx > 0
            && idx + 1 < n
            && y_sm[idx] > y_sm[idx - 1]
            && y_sm[idx] >= y_sm[idx + 1]
            && y_sm[idx] > best_local_max
        {
            best_local_max = y_sm[idx];
            apex = idx;
        }
    }
    if sigma_hint.is_none() && !best_local_max.is_finite() {
        apex = ap_lo
            + y_sm[ap_lo..=ap_hi]
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map_or(0, |(off, _)| off);
    }
    let y_ap = y_sm[apex];

    let min_valley_dist = sigma_hint.map_or(2, |s| (1.4 * s).ceil() as usize).max(2);

    let clip_walk = |lo_bound: usize, hi_bound: usize| -> (usize, bool, usize, bool) {
        let mut vmin_l = y_ap;
        let mut imin_l = apex;
        let mut rmax_l = y_ap;
        let mut rise_l = 0usize;
        let mut found_turn_l = false;
        let mut i = apex;
        while i > lo_bound {
            i -= 1;
            let yi = y_sm[i];
            if apex.saturating_sub(imin_l) >= min_valley_dist {
                let prom = (y_ap - vmin_l).max(1.0);
                let noise_step = 4.5 * vmin_l.abs().max(1.0).sqrt();
                let thresh_strict = vmin_l + noise_step.max(0.25 * prom);
                let thresh_crest = vmin_l + noise_step.max(0.04 * prom);
                if rmax_l > thresh_crest && yi < rmax_l {
                    found_turn_l = true;
                    break;
                }
                if yi <= vmin_l {
                    vmin_l = yi;
                    imin_l = i;
                    rmax_l = yi;
                    rise_l = 0;
                    continue;
                }
                rmax_l = rmax_l.max(yi);
                if i == lo_bound && i > 0 && rmax_l > thresh_crest && y_sm[i - 1] < rmax_l {
                    found_turn_l = true;
                    break;
                }
                if yi > thresh_strict {
                    rise_l += 1;
                    if rise_l >= 2 {
                        found_turn_l = true;
                        break;
                    }
                } else {
                    rise_l = 0;
                }
            } else if yi <= vmin_l {
                vmin_l = yi;
                imin_l = i;
                rmax_l = yi;
                rise_l = 0;
            }
        }
        let clipped_l = apex.saturating_sub(imin_l) >= min_valley_dist && found_turn_l;
        let out_l = if clipped_l { imin_l } else { lo_bound };

        let mut vmin_r = y_ap;
        let mut imin_r = apex;
        let mut rmax_r = y_ap;
        let mut rise_r = 0usize;
        let mut found_turn_r = false;
        let hi_lim = hi_bound.min(n - 1);
        for (idx, &yi) in y_sm.iter().enumerate().take(hi_lim + 1).skip(apex + 1) {
            if imin_r.saturating_sub(apex) >= min_valley_dist {
                let prom = (y_ap - vmin_r).max(1.0);
                let noise_step = 4.5 * vmin_r.abs().max(1.0).sqrt();
                let thresh_strict = vmin_r + noise_step.max(0.25 * prom);
                let thresh_crest = vmin_r + noise_step.max(0.04 * prom);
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
                if idx == hi_lim && idx + 1 < n && rmax_r > thresh_crest && y_sm[idx + 1] < rmax_r {
                    found_turn_r = true;
                    break;
                }
                if yi > thresh_strict {
                    rise_r += 1;
                    if rise_r >= 2 {
                        found_turn_r = true;
                        break;
                    }
                } else {
                    rise_r = 0;
                }
            } else if yi <= vmin_r {
                vmin_r = yi;
                imin_r = idx;
                rmax_r = yi;
                rise_r = 0;
            }
        }
        let clipped_r = imin_r.saturating_sub(apex) >= min_valley_dist && found_turn_r;
        let out_r = if clipped_r { imin_r } else { hi_lim };
        (out_l, clipped_l, out_r, clipped_r)
    };

    let (mut lo, mut clipped_l, mut hi, clipped_r) = clip_walk(left_in, right_in);

    let s_seed = sigma_hint.unwrap_or_else(|| {
        let foot_walk = (hi.saturating_sub(lo) / 2).clamp(15, 90);
        let l_lim = apex.saturating_sub(foot_walk).max(lo);
        let r_lim = (apex + foot_walk).min(hi);

        let mut l_foot = apex;
        let mut l_min = y_sm5[apex];
        let mut j = apex;
        while j > l_lim {
            j -= 1;
            let v = y_sm5[j];
            if v <= l_min {
                l_min = v;
                l_foot = j;
            } else if apex.saturating_sub(l_foot) >= 2
                && v > 2.5f64.mul_add(l_min.abs().max(1.0).sqrt(), l_min)
            {
                break;
            }
        }

        let mut r_foot = apex;
        let mut r_min = y_sm5[apex];
        for (idx, &v) in y_sm5.iter().enumerate().take(r_lim + 1).skip(apex + 1) {
            if v <= r_min {
                r_min = v;
                r_foot = idx;
            } else if r_foot.saturating_sub(apex) >= 2
                && v > 2.5f64.mul_add(r_min.abs().max(1.0).sqrt(), r_min)
            {
                break;
            }
        }

        let bl_idx = if l_foot < apex { l_foot } else { l_lim };
        let br_idx = if r_foot > apex { r_foot } else { r_lim };
        let base_l = y_sm[bl_idx];
        let base_r = y_sm[br_idx];
        let base_ap = if br_idx > bl_idx {
            let t = (apex - bl_idx) as f64 / (br_idx - bl_idx) as f64;
            t.mul_add(base_r - base_l, base_l)
        } else {
            0.5 * (base_l + base_r)
        };
        let half_h = 0.5 * (y_ap - base_ap).max(0.5);
        let mut l_hm = apex;
        while l_hm > bl_idx && y_sm[l_hm] - base_ap > half_h {
            l_hm -= 1;
        }
        let mut r_hm = apex;
        while r_hm < br_idx && y_sm[r_hm] - base_ap > half_h {
            r_hm += 1;
        }
        let fwhm = (r_hm.saturating_sub(l_hm) as f64).max(1.8);
        let d_min = (apex.saturating_sub(bl_idx))
            .min(br_idx.saturating_sub(apex))
            .max(1) as f64;
        (fwhm.min(2.8 * d_min) / FWHM_PER_SIGMA).clamp(0.75, 24.0)
    });

    let target_hw = (2.8 * s_seed).ceil() as usize + 2;
    let min_hw = (2.5 * s_seed).ceil() as usize + 2;

    if !clipped_l {
        if apex.saturating_sub(lo) < min_hw {
            let exp_l = apex.saturating_sub(target_hw);
            let (nl, ncl, _, _) = clip_walk(exp_l, hi);
            lo = nl;
            clipped_l = ncl;
        } else if apex.saturating_sub(lo) > target_hw + 2 {
            lo = apex.saturating_sub(target_hw);
        }
    }
    if !clipped_r {
        if hi.saturating_sub(apex) < min_hw {
            let exp_r = (apex + target_hw).min(n - 1);
            let (_, _, nr, _) = clip_walk(lo, exp_r);
            hi = nr;
        } else if hi.saturating_sub(apex) > target_hw + 2 {
            hi = (apex + target_hw).min(n - 1);
        }
    }

    (lo, clipped_l, apex, hi, s_seed)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Currie SNR over linear or quadratic local continuum"
)]
pub(super) fn compute_currie_snr(
    u: &[f64],
    b0: f64,
    b1: f64,
    b2: f64,
    amp: f64,
    mu_u: f64,
    sig_u: f64,
    mode: LossMode<'_>,
) -> f64 {
    let sqrt_2pi = (2.0 * std::f64::consts::PI).sqrt();
    let area = amp * sqrt_2pi * sig_u;
    if area <= 0.0 || !area.is_finite() {
        return 0.0;
    }
    let lim = 2.5 * sig_u;
    match mode {
        LossMode::PoissonCash => {
            let mut bkg_sum = 0.0_f64;
            for &ui in u {
                if (ui - mu_u).abs() <= lim {
                    bkg_sum += b2.mul_add(ui * ui, b1.mul_add(ui, b0)).max(0.0);
                }
            }
            // NOTE: Currie net-area variance Var(A) = A + 2*B (2*B accounts for both
            // gross-window counts and baseline-estimation variance).
            let var = 2.0f64.mul_add(bkg_sum, area).max(1e-6);
            area / var.sqrt()
        }
        LossMode::GaussianWls(inv_var) => {
            let mut var_pk = 0.0_f64;
            let mut n_pk = 0usize;
            for (&ui, &iv) in u.iter().zip(inv_var.iter()) {
                if (ui - mu_u).abs() <= lim {
                    var_pk += 1.0 / iv.max(1e-12);
                    n_pk += 1;
                }
            }
            let n_side = u.len().saturating_sub(n_pk).max(4);
            let bkg_infl = 1.0 + (n_pk as f64) / (n_side as f64);
            area / (var_pk * bkg_infl).max(1e-6).sqrt()
        }
    }
}

fn overlaps_accepted_roi(
    accepted_fits: &[(usize, usize, usize)],
    left: usize,
    right: usize,
) -> bool {
    accepted_fits.iter().any(|&(al, _, ar)| {
        let inter = ar.min(right).saturating_sub(al.max(left));
        let min_w = (ar - al).min(right - left).max(1);
        (inter as f64 / min_w as f64) > MAX_OVERLAP_FRACTION
    })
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
    let min_win = (3.5 * sigma_ch)
        .ceil()
        .clamp(CONCAVE_MIN_WINDOW_FLOOR_CH, CONCAVE_MIN_WINDOW_CAP_CH) as usize;
    mode.is_poisson()
        && window_len >= min_win
        && b0 >= CONCAVE_MIN_BASELINE
        && b1.abs() * du >= CONCAVE_MIN_REL_SLOPE * b0
}

/// Attempt nested concave-up (`b2 > 0`) continuum rescue on steep high-count Compton slopes,
/// returning `(c0_q, fit_q, dc_q, snr_q)` when `dc_q > dc_cur`.
fn try_concave_continuum_upgrade(
    u: &[f64],
    yw: &[f64],
    s_seed: f64,
    sig_bounds: (f64, f64),
    dc_cur: f64,
) -> Option<(f64, SingleFit, f64, f64)> {
    let (c0_q, fit_q, b2_q) = fit_concave_continuum_rescue(u, yw, s_seed, sig_bounds)?;
    let dc_q = (c0_q - fit_q.loss).max(0.0);
    if b2_q <= 0.0 || dc_q <= dc_cur {
        return None;
    }
    let snr_q = compute_currie_snr(
        u,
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

/// Test whether a candidate window with a downward left-to-right drop is explained
/// as well as or better by a 5-parameter downward `erfc` step (`H0_step`) than by
/// the 5-parameter Gaussian peak model (`H1`), rejecting pure Compton-edge artifacts.
fn is_compton_edge_step(
    u: &[f64],
    yw: &[f64],
    ev: &EvaluatedCandidate,
    sigma_exp: Option<f64>,
    mode: LossMode<'_>,
) -> bool {
    let n = yw.len();
    if n < 8 {
        return false;
    }
    let edge = 3.min((n / 4).max(1));
    let y_lo = yw[..edge].iter().sum::<f64>() / edge as f64;
    let y_hi = yw[n - edge..].iter().sum::<f64>() / edge as f64;
    let drop_req = 3.0 * y_hi.abs().max(1.0).sqrt();
    if y_lo - y_hi < drop_req {
        return false;
    }

    let du = (u[n - 1] - u[0]).max(4.0);
    let sigma_seed = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let Some(c_step) = fit_step_continuum(u, yw, sigma_seed, (0.50, (0.42 * du).max(0.6)), mode)
    else {
        return false;
    };
    c_step <= ev.fit.loss + COMPTON_STEP_MIN_MARGIN
}

/// Re-evaluate singlet deviance on the candidate's own refined `μ ± 2.5σ + pad_ch` ROI
/// (`[l_raw..=r_raw]` clamped to `[ev.lo..=ev.hi]`) when Pass 1's initial seed window was
/// wider than the emitted ROI, so outer channels discarded from the ROI cannot artificially
/// inflate `ΔC` past `dc_min`.
fn refined_singlet_deviance(
    spectrum_x: &[f64],
    u: &mut [f64],
    yw: &[f64],
    inv_var_full: Option<&[f64]>,
    ev: &EvaluatedCandidate,
    s_exp: Option<f64>,
    dc_min: f64,
) -> f64 {
    let last_idx = spectrum_x.len() - 1;
    let c_idx = searchsorted_left(spectrum_x, ev.mu_x).min(last_idx);
    let s_ref = s_exp.unwrap_or(ev.fit.sigma_u);
    let pad_ch = ROI_EDGE_PADDING_CHANNELS.max((0.40 * s_ref).ceil() as usize);
    let l_raw = searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(-ev.sig_x, ev.mu_x))
        .saturating_sub(pad_ch)
        .min(c_idx.saturating_sub(1))
        .max(ev.lo);
    let r_raw = searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(ev.sig_x, ev.mu_x))
        .saturating_add(pad_ch)
        .max((c_idx + 1).min(last_idx))
        .min(last_idx)
        .min(ev.hi);

    if (l_raw == ev.lo && r_raw == ev.hi) || r_raw.saturating_sub(l_raw) < MIN_ROI_CHANNELS {
        return ev.dc;
    }

    let sub_lo = l_raw - ev.lo;
    let sub_hi = r_raw - ev.lo;
    // Re-center `u_r` in place around the midpoint of `[l_raw..=r_raw]` so `u_r[0] < 0 < u_r[last]`
    // holds even when `ev.apex` was displaced from `ev.mu_x`, preserving affine `x`-invariance.
    let u_mid = 0.5 * (u[sub_lo] + u[sub_hi]);
    let u_r = &mut u[sub_lo..=sub_hi];
    for slot in &mut *u_r {
        *slot -= u_mid;
    }
    let y_r = &yw[sub_lo..=sub_hi];
    let mode_r = inv_var_full.map_or(LossMode::PoissonCash, |iv| {
        LossMode::GaussianWls(&iv[l_raw..=r_raw])
    });

    let (_, _, c0_r) = fit_null_continuum(u_r, y_r, mode_r);
    if !c0_r.is_finite() {
        return 0.0;
    }
    let du_r = (u_r[u_r.len() - 1] - u_r[0]).max(4.0);
    let sig_lo = 0.50_f64.max(0.5 * ev.fit.sigma_u);
    let sig_hi = (1.5 * ev.fit.sigma_u)
        .min((0.42 * du_r).max(0.6))
        .max(sig_lo);
    let fit_r = fit_single_gaussian(u_r, y_r, ev.fit.sigma_u, (sig_lo, sig_hi), mode_r);
    if !fit_r.loss.is_finite() || fit_r.amp <= 0.0 || !fit_r.sigma_u.is_finite() {
        return 0.0;
    }

    let mut dc_r = (c0_r - fit_r.loss).max(0.0);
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
        let sig_hi_q = (1.5 * ev.fit.sigma_u)
            .min((0.40 * du_r).max(0.6))
            .max(sig_lo);
        if let Some((_, _, dc_q, _)) =
            try_concave_continuum_upgrade(u_r, y_r, ev.fit.sigma_u, (sig_lo, sig_hi_q), dc_r)
        {
            dc_r = dc_q;
        }
    }
    dc_r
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
    let n = spectrum_y.len();
    let mut rejections = RejectionCounts::default();
    if n < MIN_ROI_CHANNELS
        || validate_spectrum_inputs(spectrum_y, spectrum_x, config.variance).is_err()
    {
        rejections.sanity = candidates.len();
        let log = rejections.format_summary(candidates.len(), 0);
        return (Vec::new(), log, None);
    }

    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&v| v < 0.0);
    let y_sm3 = smooth_binomial(spectrum_y, 1);
    let y_sm5 = smooth_binomial(spectrum_y, 2);
    let inv_var_full: Option<Vec<f64>> = if is_net_or_var {
        let v_vec: Vec<f64> = match config.variance {
            Some(v) if v.len() == n => v
                .iter()
                .map(|&vi| 1.0 / (if vi.is_finite() { vi.max(1e-6) } else { 1.0 }))
                .collect(),
            _ => estimate_skellam_fallback_variance(spectrum_y, &y_sm3)
                .into_iter()
                .map(|v| 1.0 / v.max(1e-6))
                .collect(),
        };
        Some(v_vec)
    } else {
        None
    };

    let sens = if config.sensitivity_sigma.is_finite() {
        config.sensitivity_sigma.max(1.5)
    } else {
        4.0
    };
    let base_dc_min = (sens + 0.5).powi(2).max(12.0);
    let currie_min = (sens + 0.2).max(2.5);

    let dx_all = compute_local_dx(spectrum_x);
    let dx_med = median(&dx_all).max(1e-12);
    let i_lld = find_lld_end(spectrum_y, !is_net_or_var);
    // Affine-invariant LLD onset origin: always at physical E >= 0 (even when x[0] < 0),
    // and under the quadrature model σ²(t) = a0 + a1*t + a2*t² any positive LLD offset
    // is absorbed exactly into (a0, a1) while preserving a0, a1, a2 >= 0.
    let x0 = spectrum_x[i_lld.min(n - 1)];

    // Pass 1: Fit all valid candidates with joint 5-parameter Cash/WLS solver.
    let mut evals: Vec<EvaluatedCandidate> = Vec::with_capacity(candidates.len());
    let mut u_buf: Vec<f64> = Vec::with_capacity(64);
    for cand in candidates {
        if cand.left >= cand.right
            || cand.right >= n
            || cand.centre >= n
            || cand.right - cand.left < MIN_ROI_CHANNELS
        {
            rejections.sanity += 1;
            continue;
        }

        let (lo, clipped_l, apex, hi, s_seed) = valley_clip_and_seed(
            &y_sm3,
            &y_sm5,
            cand.left,
            cand.centre,
            cand.right,
            cand.sigma_est,
        );
        if hi.saturating_sub(lo) < MIN_ROI_CHANNELS || apex < 4 || apex + 3 >= n {
            rejections.sanity += 1;
            continue;
        }
        if !is_net_or_var && apex <= i_lld + 2 {
            rejections.sanity += 1;
            continue;
        }

        let dx_c = dx_all[apex];
        let x_ap = spectrum_x[apex];
        u_buf.clear();
        u_buf.extend(spectrum_x[lo..=hi].iter().map(|&xi| (xi - x_ap) / dx_c));
        let u = u_buf.as_slice();
        let yw = &spectrum_y[lo..=hi];
        let mode = inv_var_full.as_ref().map_or(LossMode::PoissonCash, |iv| {
            LossMode::GaussianWls(&iv[lo..=hi])
        });

        let (_, _, c0) = fit_null_continuum(u, yw, mode);
        if !c0.is_finite() || c0 < base_dc_min {
            rejections.bad_fit += 1;
            continue;
        }

        let du = (u[u.len() - 1] - u[0]).max(4.0);
        let mut fit = fit_single_gaussian(u, yw, s_seed, (0.50, (0.42 * du).max(0.6)), mode);
        if !fit.loss.is_finite() || fit.amp <= 0.0 || !fit.sigma_u.is_finite() {
            rejections.fit_failed += 1;
            continue;
        }

        let mut c0_eff = c0;
        let mut dc = (c0 - fit.loss).max(0.0);
        let mut snr_currie =
            compute_currie_snr(u, fit.b0, fit.b1, 0.0, fit.amp, fit.mu_u, fit.sigma_u, mode);

        // Concave-up (`b2 >= 0`) exponential Compton-slope rescue: on steep high-count
        // slopes, a straight baseline chord sits above the midpoint continuum and suppresses
        // real peaks (e.g. Pb-214 351.9 keV on NaI NORM). Comparing nested H0_quad vs H1_quad
        // recovers the peak without admitting convex humps (`b2` strictly >= 0).
        if is_concave_continuum_eligible(mode, yw.len(), fit.sigma_u, fit.b0, fit.b1, du)
            && (dc < base_dc_min || snr_currie < currie_min)
            && let Some((c0_q, fit_q, dc_q, snr_q)) =
                try_concave_continuum_upgrade(u, yw, s_seed, (0.50, (0.40 * du).max(0.6)), dc)
        {
            c0_eff = c0_q;
            fit = fit_q;
            dc = dc_q;
            snr_currie = snr_q;
        }

        let mu_x = fit.mu_u.mul_add(dx_c, x_ap);
        let sig_x = fit.sigma_u * dx_c;

        evals.push(EvaluatedCandidate {
            lo,
            clipped_l,
            apex,
            hi,
            dx_c,
            fit,
            c0: c0_eff,
            dc,
            snr_currie,
            mu_x,
            sig_x,
            sigma_pred: cand.sigma_pred,
        });
    }

    // Self-calibrate singlet physical resolution curve across the spectrum and compute
    // the N_0 = 60-anchored look-elsewhere deviance threshold for Pass 2.
    let x_max = spectrum_x[n - 1];
    let x_span_all = (x_max - x0).abs().max(1e-12);
    let max_sig_ch = (0.03 * n as f64).clamp(8.0, 32.0);
    let res_model = ResolutionModel::from_anchors(&evals, x0, x_max, dx_med, i_lld, n, max_sig_ch);
    let n_eff = res_model.effective_trials(spectrum_x, &dx_all, i_lld);
    // NOTE: Look-elsewhere Wilks correction adds 2*ln(N_eff / N_0) when N_eff > N_0
    // to hold the spectrum-wide false-positive rate constant across independent resolution elements.
    let dc_min = 2.0_f64.mul_add((n_eff / LOOK_ELSEWHERE_N0).max(1.0).ln(), base_dc_min);
    let ll_res = res_model.calibrated();

    tracing::debug!(
        n_eff,
        base_dc_min,
        dc_min,
        i_lld,
        n_channels = n,
        "Computed look-elsewhere deviance gate"
    );

    // Pass 2: Validate singlets, rescue Rayleigh doublets, and split sub-Sparrow blends.
    let mut validated: Vec<ValidatedPeak> = Vec::with_capacity(evals.len() + 4);
    let mut next_pair_id = 1usize;

    for ev in &evals {
        let has_left_valley = !is_net_or_var && has_prior_left_valley(&y_sm5, i_lld, ev.apex);
        if !is_net_or_var && !has_left_valley {
            let near_edge = ev.apex.saturating_sub(i_lld) <= (4.0 * ev.fit.sigma_u).ceil() as usize;
            let lld_ramp_span = (10.0 * ev.fit.sigma_u).ceil().clamp(25.0, 120.0) as usize;
            let on_lld_ramp =
                ev.apex > i_lld && ev.apex.saturating_sub(i_lld) <= lld_ramp_span && {
                    let run_max = y_sm5[i_lld..ev.apex]
                        .iter()
                        .copied()
                        .fold(0.0_f64, f64::max);
                    run_max <= 1.15 * y_sm5[ev.apex]
                };
            if near_edge || on_lld_ramp {
                let r_end = (ev.apex + (3.5 * ev.fit.sigma_u).ceil() as usize).min(n - 1);
                let right_min = if r_end > ev.apex {
                    y_sm5[ev.apex + 1..=r_end]
                        .iter()
                        .copied()
                        .fold(f64::INFINITY, f64::min)
                } else {
                    y_sm5[ev.apex]
                };
                if right_min > 0.45 * y_sm5[ev.apex] {
                    rejections.bad_fit += 1;
                    rejections.lld_ramp += 1;
                    continue;
                }
            }
        }

        let sigma_exp = ll_res
            .map(|m| m.predict_sigma_ch(ev.mu_x, ev.dx_c))
            .or(ev.sigma_pred);

        let x_ap = spectrum_x[ev.apex];
        u_buf.clear();
        u_buf.extend(
            spectrum_x[ev.lo..=ev.hi]
                .iter()
                .map(|&xi| (xi - x_ap) / ev.dx_c),
        );
        let yw = &spectrum_y[ev.lo..=ev.hi];
        let mode = inv_var_full.as_ref().map_or(LossMode::PoissonCash, |iv| {
            LossMode::GaussianWls(&iv[ev.lo..=ev.hi])
        });
        let win = DoubletWindow {
            spectrum_x,
            y_sm3: &y_sm3,
            u: &u_buf,
            yw,
            mode,
        };

        let extrap_margin_ev = ll_res.map_or(0.0, |m| m.extrapolation_margin(ev.mu_x));

        // Pass 2A: Resolved Rayleigh doublet / multiplet rescue (`H1 -> H2 -> H3 -> H4`).
        if let Some(rescue) =
            try_rayleigh_multiplet_rescue(win, ev, sigma_exp, extrap_margin_ev, currie_min)
        {
            let sig_ok = sigma_exp.is_none_or(|se| {
                let lo_scale = 0.48 / (1.0 + extrap_margin_ev);
                let hi_scale = 1.95 * (1.0 + extrap_margin_ev);
                let lo_c = (lo_scale * se).min(se - 0.35).max(0.55);
                let hi_c = (hi_scale * se).max(se + 0.85);
                rescue.sigma_u >= lo_c && rescue.sigma_u <= hi_c
            });
            let score = (ev.c0 - rescue.loss).max(ev.dc);
            if sig_ok && rescue.sigma_u <= max_sig_ch && score >= dc_min {
                let pid = Some(next_pair_id);
                next_pair_id += 1;
                let sig_x = rescue.sigma_u * ev.dx_c;
                for (k, mu_x) in rescue.centroids_x.into_iter().enumerate() {
                    validated.push(ValidatedPeak {
                        score,
                        mu_x,
                        sig_x,
                        dx_c: ev.dx_c,
                        pair_id: pid,
                        is_sub_sparrow: false,
                        min_lo: (k == 0 && ev.clipped_l).then_some(ev.lo),
                    });
                }
                continue;
            }
        }

        let t_e = ((ev.mu_x - x0).max(0.0) / x_span_all).clamp(0.0, 1.0);
        let asym_low_e_compton_tail =
            !is_net_or_var && t_e <= 0.08 && y_sm5[ev.hi] > 1.35 * y_sm5[ev.lo].max(1.0);

        // Pass 2B: Width-constrained sub-Sparrow blend splitting (`config.split_blends == true`).
        if config.split_blends
            && !asym_low_e_compton_tail
            && let Some(ll) = ll_res
            && ll.allows_sub_sparrow_split()
        {
            let sigma_exp_ll = ll.predict_sigma_ch(ev.mu_x, ev.dx_c);
            if (is_net_or_var || ev.apex > i_lld + (5.0 * sigma_exp_ll).ceil() as usize)
                && let Some((df, mu1_x, mu2_x)) = try_sub_sparrow_blend_split(win, ev, sigma_exp_ll)
            {
                let score = (ev.c0 - df.loss).max(ev.dc);
                if score >= dc_min {
                    let pid = Some(next_pair_id);
                    next_pair_id += 1;
                    let sig_x = df.sigma_u * ev.dx_c;
                    validated.push(ValidatedPeak {
                        score,
                        mu_x: mu1_x,
                        sig_x,
                        dx_c: ev.dx_c,
                        pair_id: pid,
                        is_sub_sparrow: true,
                        min_lo: ev.clipped_l.then_some(ev.lo),
                    });
                    validated.push(ValidatedPeak {
                        score,
                        mu_x: mu2_x,
                        sig_x,
                        dx_c: ev.dx_c,
                        pair_id: pid,
                        is_sub_sparrow: true,
                        min_lo: None,
                    });
                    continue;
                }
            }
        }

        // Single-peak acceptance gates.
        // If `dc_min > base_dc_min` (`N_eff > 60`), a steep-slope peak whose linear-chord `dc`
        // landed inside `[base_dc_min, dc_min)` with `snr_currie >= currie_min` skipped concave
        // continuum rescue in Pass 1 (preserving Pass-1 anchor collection); evaluate it here.
        let mut ev_singlet = *ev;
        let du_ev = (u_buf[u_buf.len() - 1] - u_buf[0]).max(4.0);
        if ev_singlet.dc < dc_min
            && ev_singlet.dc >= base_dc_min
            && ev_singlet.snr_currie >= currie_min
            && is_concave_continuum_eligible(
                mode,
                yw.len(),
                ev_singlet.fit.sigma_u,
                ev_singlet.fit.b0,
                ev_singlet.fit.b1,
                du_ev,
            )
            && let Some((c0_q, fit_q, dc_q, snr_q)) = try_concave_continuum_upgrade(
                &u_buf,
                yw,
                ev_singlet.fit.sigma_u,
                (0.50, (0.40 * du_ev).max(0.6)),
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
        let sigma_exp_singlet = ll_res
            .map(|m| m.predict_sigma_ch(ev_singlet.mu_x, ev_singlet.dx_c))
            .or(ev_singlet.sigma_pred);
        let t_e_singlet = ((ev_singlet.mu_x - x0).max(0.0) / x_span_all).clamp(0.0, 1.0);

        // Low-energy scintillator K X-ray + backscatter complexes sitting above a genuine
        // post-LLD valley span multiple unresolved Kα/Kβ lines (~63-95 keV) plus a Compton
        // shoulder, broadening apparent Gaussian σ up to ~3.4x monoenergetic `sigma_exp`.
        let is_scint_low_e_complex = has_left_valley
            && t_e_singlet <= 0.08
            && ev_singlet.dc >= 100.0
            && ev_singlet.fit.se_sigma_rel <= 0.15
            && ll_res.is_none_or(PhysicalResolution::allows_sub_sparrow_split);
        let extrap_margin = ll_res.map_or(0.0, |m| m.extrapolation_margin(ev_singlet.mu_x));
        let corridor_ok = sigma_exp_singlet.is_none_or(|se| {
            let lo_scale = 0.48 / (1.0 + extrap_margin);
            let hi_scale = 1.95 * (1.0 + extrap_margin);
            let lo_c = (lo_scale * se).min(se - 0.35).max(SINGLET_MIN_SIGMA_CH);
            let hi_c = if is_scint_low_e_complex {
                (3.5 * se).max(se + 0.85).min(0.55 * max_sig_ch)
            } else {
                (hi_scale * se).max(se + 0.85)
            };
            ev_singlet.fit.sigma_u >= lo_c && ev_singlet.fit.sigma_u <= hi_c
        });
        let contrast_ok = is_net_or_var
            || ev_singlet.fit.b0 <= 1.0
            || ev_singlet.fit.amp >= SINGLET_MIN_CONTRAST_RATIO * ev_singlet.fit.b0
            || ev_singlet.snr_currie >= SINGLET_HIGH_SNR_CONTRAST_BYPASS;
        let bounds_ok = ev_singlet.mu_x >= spectrum_x[ev_singlet.lo]
            && ev_singlet.mu_x <= spectrum_x[ev_singlet.hi];

        if ev_singlet.dc < dc_min {
            rejections.bad_fit += 1;
            rejections.deviance += 1;
        } else if ev_singlet.snr_currie < currie_min {
            rejections.bad_fit += 1;
            rejections.currie_snr += 1;
        } else if ev_singlet.fit.se_sigma_rel > SINGLET_MAX_SE_SIGMA_REL
            || ev_singlet.fit.sigma_u < SINGLET_MIN_SIGMA_CH
            || ev_singlet.fit.sigma_u > max_sig_ch
            || !corridor_ok
        {
            rejections.bad_fit += 1;
            rejections.corridor += 1;
        } else if !contrast_ok || !bounds_ok {
            rejections.bad_fit += 1;
            rejections.contrast += 1;
        } else if is_compton_edge_step(&u_buf, yw, &ev_singlet, sigma_exp_singlet, mode) {
            rejections.bad_fit += 1;
            rejections.compton_edge += 1;
        } else if refined_singlet_deviance(
            spectrum_x,
            &mut u_buf,
            yw,
            inv_var_full.as_deref(),
            &ev_singlet,
            sigma_exp_singlet,
            dc_min,
        ) < dc_min
        {
            rejections.bad_fit += 1;
            rejections.refined_deviance += 1;
        } else {
            validated.push(ValidatedPeak {
                score: ev_singlet.dc,
                mu_x: ev_singlet.mu_x,
                sig_x: ev_singlet.sig_x,
                dx_c: ev_singlet.dx_c,
                pair_id: None,
                is_sub_sparrow: false,
                min_lo: ev_singlet.clipped_l.then_some(ev_singlet.lo),
            });
        }
    }

    // Pass 3: Strongest-first unit-safe deduplication & valley/midpoint 1-ch ROI splitting.
    let accepted_fits = build_and_split_rois(spectrum_x, &y_sm3, validated, &mut rejections);

    tracing::debug!(
        candidates = candidates.len(),
        accepted = accepted_fits.len(),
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

    let log_info = rejections.format_summary(candidates.len(), accepted_fits.len());
    let resolution_summary = res_model.to_public_summary(n_eff);
    (accepted_fits, log_info, Some(resolution_summary))
}

/// Deduplicate validated peaks strongest-first, construct `μ ± 2.5σ + pad` ROIs,
/// split overlapping adjacent ROIs at their valley (or midpoint for sub-Sparrow blends),
/// and enforce final bounds and overlap invariants.
fn build_and_split_rois(
    spectrum_x: &[f64],
    y_sm3: &[f64],
    mut validated: Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) -> Vec<(usize, usize, usize)> {
    let n = spectrum_x.len();
    validated.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<ValidatedPeak> = Vec::with_capacity(validated.len());
    for pk in validated {
        let is_dup = kept.iter().any(|k| {
            // INVARIANT: Sibling components from the same multiplet split share pair_id
            // and must not deduplicate each other.
            if pk.pair_id.is_some() && pk.pair_id == k.pair_id {
                return false;
            }
            let tol = (1.9 * pk.sig_x.min(k.sig_x)).max(2.2 * pk.dx_c.min(k.dx_c));
            (pk.mu_x - k.mu_x).abs() <= tol
        });
        if is_dup {
            rejections.duplicate += 1;
        } else {
            kept.push(pk);
        }
    }
    kept.sort_by(|a, b| a.mu_x.total_cmp(&b.mu_x));

    let last_idx = n - 1;
    let mut raw_rois: Vec<RawRoi> = kept
        .iter()
        .map(|pk| {
            let centre = searchsorted_left(spectrum_x, pk.mu_x).min(last_idx);
            let left =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(-pk.sig_x, pk.mu_x))
                    .saturating_sub(ROI_EDGE_PADDING_CHANNELS)
                    .min(centre.saturating_sub(1));
            let right =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(pk.sig_x, pk.mu_x))
                    .saturating_add(ROI_EDGE_PADDING_CHANNELS)
                    .max((centre + 1).min(last_idx))
                    .min(last_idx);
            RawRoi {
                left,
                centre,
                right,
                pair_id: pk.pair_id,
                is_sub_sparrow: pk.is_sub_sparrow,
                mu_x: pk.mu_x,
                min_lo: pk.min_lo,
            }
        })
        .collect();

    for k in 0..raw_rois.len().saturating_sub(1) {
        let a = raw_rois[k];
        let b = raw_rois[k + 1];
        if a.right <= b.left {
            continue;
        }
        if b.centre < a.centre + 2 {
            continue;
        }

        let same_sub_sparrow =
            a.pair_id.is_some() && a.pair_id == b.pair_id && a.is_sub_sparrow && b.is_sub_sparrow;
        let split_m = if same_sub_sparrow {
            searchsorted_left(spectrum_x, 0.5 * (a.mu_x + b.mu_x)).clamp(a.centre + 1, b.centre - 1)
        } else {
            let v = a.centre
                + 1
                + y_sm3[a.centre + 1..b.centre]
                    .iter()
                    .enumerate()
                    .min_by(|x1, x2| x1.1.total_cmp(x2.1))
                    .map_or(0, |(off, _)| off);
            v.clamp(a.centre + 1, b.centre - 1)
        };

        let new_r1 = (split_m + 1).min(last_idx);
        let new_l2 = split_m;
        let new_l1 = a.left.min(new_r1.saturating_sub(MIN_ROI_CHANNELS));
        let new_r2 = b.right.max((new_l2 + MIN_ROI_CHANNELS).min(last_idx));
        raw_rois[k].left = new_l1;
        raw_rois[k].right = new_r1;
        raw_rois[k + 1].left = new_l2;
        raw_rois[k + 1].right = new_r2;
    }

    // Prevent `μ - 2.5σ - 3` from extending leftward past an unaccepted spike/LLD valley
    // when no accepted left-neighbor ROI already clipped `left`.
    for k in 0..raw_rois.len() {
        let roi = raw_rois[k];
        if let Some(lo_val) = roi.min_lo
            && lo_val > roi.left
            && lo_val < roi.centre
            && (k == 0 || raw_rois[k - 1].right <= roi.left)
        {
            raw_rois[k].left = lo_val;
        }
    }

    let max_width = ((n as f64 * MAX_ROI_SPECTRUM_FRACTION).ceil() as usize).max(MIN_ROI_CHANNELS);
    let mut accepted_fits: Vec<(usize, usize, usize)> = Vec::with_capacity(raw_rois.len());
    for roi in raw_rois {
        let (l, c, r) = (roi.left, roi.centre, roi.right);
        let w = r.saturating_sub(l);
        if !(l < c && c < r && r < n && w >= MIN_ROI_CHANNELS && w <= max_width) {
            rejections.bad_fit += 1;
            rejections.roi_bounds += 1;
            continue;
        }
        if overlaps_accepted_roi(&accepted_fits, l, r) {
            rejections.duplicate += 1;
            continue;
        }
        accepted_fits.push((l, c, r));
    }
    accepted_fits
}

/// Validates candidate `(left, centre, right)` ROIs using joint Cash Poisson MLE.
///
/// Applies detector resolution gating, Rayleigh/sub-Sparrow doublet rescue, and
/// `μ ± 2.5σ + 3 ch` ROI refinement using [`PeakFinderConfig::default`].
///
/// # Errors
///
/// Returns [`super::peak_search::PeakFinderError`] if `spectrum_y` and
/// `spectrum_x` differ in length, contain non-finite values, or `spectrum_x`
/// is not strictly increasing.
pub fn peak_discriminator(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    peak_candidates: &[PeakRoi],
) -> PeakResult<(Vec<PeakRoi>, String)> {
    validate_spectrum_inputs(spectrum_y, spectrum_x, None)?;
    let regions: Vec<CandidateRegion> = peak_candidates
        .iter()
        .map(|&(left, centre, right)| CandidateRegion {
            left,
            centre,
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

#[cfg(test)]
mod tests {
    use super::super::peak_search::PeakFinderError;
    use super::*;

    #[test]
    fn linear_baseline_recovers_exact_slope_and_intercept() {
        let x: Vec<f64> = (0..20).map(|i| (i as f64).mul_add(2.0, 100.0)).collect();
        let y: Vec<f64> = x.iter().map(|&xi| 1.5f64.mul_add(xi, 40.0)).collect();
        let (slope, intercept) = estimate_linear_baseline(&x, &y);
        assert!((slope - 1.5).abs() < 1e-10);
        assert!((intercept - 40.0).abs() < 1e-10);
    }

    #[test]
    fn discriminator_rejects_flat_and_duplicate_candidates() {
        let x: Vec<f64> = (0..100).map(|i| (i as f64).mul_add(2.0, 50.0)).collect();
        let mut y = vec![100.0; 100];
        for (i, yi) in y.iter_mut().enumerate() {
            let d = i as f64 - 50.0;
            *yi = 500.0f64.mul_add((-0.5 * d * d / 9.0).exp(), *yi);
        }

        // Two overlapping windows around the same peak + one flat window.
        let candidates = [(35, 50, 65), (38, 50, 62), (5, 15, 25)];
        let (accepted, log) = peak_discriminator(&y, &x, &candidates).unwrap();
        assert_eq!(accepted.len(), 1);
        assert!(log.contains("Duplicate: 1"));
    }

    #[test]
    fn peak_discriminator_validates_nan_length_and_monotonicity() {
        let x: Vec<f64> = (0..64).map(|i| i as f64).collect();
        let y = vec![50.0; 64];
        let cands = [(15, 30, 45)];

        assert_eq!(
            peak_discriminator(&y, &x[..63], &cands),
            Err(PeakFinderError::LengthMismatch {
                y_len: 64,
                x_len: 63,
            })
        );

        let mut x_nan = x.clone();
        x_nan[30] = f64::NAN;
        assert_eq!(
            peak_discriminator(&y, &x_nan, &cands),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_x",
            })
        );

        let mut y_inf = y.clone();
        y_inf[30] = f64::INFINITY;
        assert_eq!(
            peak_discriminator(&y_inf, &x, &cands),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_y",
            })
        );

        let mut x_dup = x;
        x_dup[30] = x_dup[29];
        assert_eq!(
            peak_discriminator(&y, &x_dup, &cands),
            Err(PeakFinderError::NonMonotonicX)
        );
    }

    #[test]
    fn extrapolated_multiplet_corridor_rescues_high_energy_doublet() {
        let n = 1024usize;
        let dx = 2.5_f64;
        let x: Vec<f64> = (0..n).map(|i| (i as f64).mul_add(dx, 10.0)).collect();
        let mut y = vec![25.0_f64; n];

        let add_peak = |buf: &mut [f64], mu_ch: f64, sig_ch: f64, amp: f64| {
            for (i, slot) in buf.iter_mut().enumerate() {
                let z = (i as f64 - mu_ch) / sig_ch;
                *slot = amp.mul_add((-0.5 * z * z).exp(), *slot);
            }
        };

        // Two clean low-energy anchors establish a TwoAnchor calibration on t in [0.05, 0.16],
        // extrapolating sigma_exp ~ 2.95 ch near ch 890 while true quadratic broadening gives 6.1 ch (~2.07x).
        add_peak(&mut y, 52.0, 1.6, 1400.0);
        add_peak(&mut y, 160.0, 1.85, 1200.0);
        // Resolved Rayleigh doublet far in the high-energy extrapolation zone (ch 884 & 903, sep ~ 3.1 sigma).
        add_peak(&mut y, 884.0, 6.1, 1100.0);
        add_peak(&mut y, 903.0, 6.1, 950.0);
        for v in &mut y {
            *v = v.round();
        }

        let regions = [
            CandidateRegion {
                left: 40,
                centre: 52,
                right: 64,
                sigma_est: Some(1.6),
                sigma_pred: None,
            },
            CandidateRegion {
                left: 146,
                centre: 160,
                right: 174,
                sigma_est: Some(1.85),
                sigma_pred: None,
            },
            CandidateRegion {
                left: 855,
                centre: 884,
                right: 935,
                sigma_est: Some(12.0),
                sigma_pred: None,
            },
        ];
        let (accepted, log, res_opt) =
            discriminate_candidates(&y, &x, &regions, &PeakFinderConfig::default());
        let high_e_centres: Vec<usize> = accepted
            .iter()
            .map(|&(_, c, _)| c)
            .filter(|&c| c > 800)
            .collect();
        assert_eq!(
            high_e_centres.len(),
            2,
            "expected both extrapolated high-energy doublet components rescued, got {high_e_centres:?} (all={accepted:?}, res={res_opt:?}, log={log})"
        );
    }

    #[test]
    fn look_elsewhere_neff_suppresses_marginal_16k_hpge_bump_with_scale_invariance() {
        use super::super::peak_search::{PeakFinderConfig, find_peaks_with_config};

        fn add_gaussian(buf: &mut [f64], mu_ch: f64, amp: f64, sig_ch: f64) {
            let center = mu_ch.round() as usize;
            let span = (6.0 * sig_ch).ceil() as usize;
            let lo = center.saturating_sub(span);
            let hi = (center + span).min(buf.len() - 1);
            for (i, slot) in buf.iter_mut().enumerate().take(hi + 1).skip(lo) {
                let z = (i as f64 - mu_ch) / sig_ch;
                *slot = amp.mul_add((-0.5 * z * z).exp(), *slot);
            }
        }

        // 16,384-channel HPGe spectrum (N_eff >> 60): 4 strong anchors + 1 marginal ΔC ~ 23–24 bump.
        let n_hpge = 16_384usize;
        let x_kev: Vec<f64> = (0..n_hpge).map(|i| (i as f64).mul_add(0.2, 5.0)).collect();
        let sig_hpge = |i: usize| 9.0_f64.mul_add(i as f64 / n_hpge as f64, 4.84).sqrt();

        let mut y_hpge = vec![10.0_f64; n_hpge];
        y_hpge[..20].fill(0.0); // LLD cutoff
        for &(mu_ch, amp) in &[
            (1_500.35_f64, 450.0_f64),
            (5_000.35, 420.0),
            (10_500.35, 380.0),
            (14_500.35, 350.0),
        ] {
            add_gaussian(&mut y_hpge, mu_ch, amp, sig_hpge(mu_ch.round() as usize));
        }
        // Marginal bump near ch 7500 (σ ≈ 2.99 ch): ΔC ≈ 23.5 (> 20.25 base, < ~27.4 look-elsewhere), Currie ≈ 4.3
        let bump_ch = 7_500usize;
        let bump_mu = 7_500.35_f64;
        let s_bump = sig_hpge(bump_ch);
        add_gaussian(&mut y_hpge, bump_mu, 11.4, s_bump);
        for yi in &mut y_hpge {
            *yi = yi.round();
        }

        // 1. At default sensitivity_sigma = 4.0, look-elsewhere trial factor suppresses the ch 7500 bump.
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
                .all(|&(_, c, _)| c.abs_diff(bump_ch) > 25),
            "marginal bump near ch {bump_ch} should be suppressed at s=4.0: {:?}",
            res_4.peaks
        );

        // 2. Lowering sensitivity_sigma to 3.2 lowers dc_min below ~23.5 and recovers the bump.
        let cfg_low = PeakFinderConfig {
            sensitivity_sigma: 3.2,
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
                .any(|&(_, c, _)| c.abs_diff(bump_ch) <= 2),
            "expected ch {bump_ch} bump when sensitivity_sigma=3.2, got {:?}",
            res_32.peaks
        );

        // 3. Exact x-axis scale & offset invariance across eV, keV, MeV, uncalibrated, and shifted axes.
        let x_ev: Vec<f64> = x_kev.iter().map(|&v| v * 1_000.0).collect();
        let x_mev: Vec<f64> = x_kev.iter().map(|&v| v * 1e-3).collect();
        let x_uncal: Vec<f64> = (0..n_hpge).map(|i| i as f64).collect();
        let x_shift: Vec<f64> = x_kev.iter().map(|&v| v - 800.0).collect();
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

        // 4. Short broad-peak spectrum (N_eff <= 60): equivalent ΔC ~ 23–24 peak passes at default s = 4.0!
        let n_scint = 512usize;
        let x_scint: Vec<f64> = (0..n_scint)
            .map(|i| (i as f64).mul_add(3.0, 10.0))
            .collect();
        let mut y_scint = vec![10.0_f64; n_scint];
        y_scint[..8].fill(0.0);
        for &(mu_ch, amp, sig) in &[
            (60.0_f64, 500.0_f64, 4.2_f64),
            (160.0, 460.0, 4.8),
            (360.0, 420.0, 5.6),
            (450.0, 390.0, 6.0),
            // Marginal broad peak at ch 255 (σ = 5.2 ch): ΔC ≈ 23–25, Currie > 4.3, passes because N_eff <= 60
            (255.0, 8.8, 5.2),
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
                .any(|&(_, c, _)| c.abs_diff(255) <= 2),
            "expected ch 255 marginal peak to pass on N_eff <= 60 scintillator spectrum: {:?}",
            res_scint.peaks
        );

        // 5. Single-anchor and zero-anchor 16k HPGe spectra also suppress the marginal bump.
        let mut y_single_anchor = vec![10.0_f64; n_hpge];
        y_single_anchor[..20].fill(0.0);
        add_gaussian(&mut y_single_anchor, bump_mu, 11.4, s_bump);
        let mut y_zero_anchor = y_single_anchor.clone();
        for yi in &mut y_zero_anchor {
            *yi = yi.round();
        }
        assert!(
            find_peaks_with_config(&y_zero_anchor, &x_kev, &cfg_default)
                .unwrap()
                .peaks
                .is_empty(),
            "zero-anchor 16k prior must also suppress marginal ΔC~23.5 noise bump at s=4.0"
        );

        add_gaussian(&mut y_single_anchor, 10_500.35, 380.0, sig_hpge(10_500));
        for yi in &mut y_single_anchor {
            *yi = yi.round();
        }
        let res_1a = find_peaks_with_config(&y_single_anchor, &x_kev, &cfg_default).unwrap();
        assert_eq!(
            res_1a.peaks.len(),
            1,
            "single-anchor 16k spectrum must keep only the anchor"
        );
    }

    #[test]
    fn refined_deviance_recenters_offset_apex_and_preserves_broad_scintillator_sidebands() {
        use super::super::peak_search::{PeakFinderConfig, find_peaks_with_config};

        // 1. Offset apex reproducer: small ripple at ch 505 sets `ev.apex = 505` (with wide
        // multiscale `sigma_est = 7.0`), while a clean 8σ Gaussian (`amp = 42, σ = 1.6`) sits at
        // ch 518. `refined_singlet_deviance` slices `[511..=525]` (`u = [+6..=+20]` relative to
        // `ev.apex`) and must re-center `u_r` around `u_mid` rather than `ev.apex`.
        let n1 = 1_000usize;
        let x1: Vec<f64> = (0..n1).map(|i| (i as f64).mul_add(1.5, 10.0)).collect();
        let mut y1 = vec![20.0_f64; n1];
        y1[504] = 22.0;
        y1[505] = 24.0;
        y1[506] = 22.0;
        for (i, slot) in y1.iter_mut().enumerate().take(528).skip(508) {
            let z = (i as f64 - 518.0) / 1.6;
            *slot = 42.0_f64.mul_add((-0.5 * z * z).exp(), *slot).round();
        }
        let offset_cand = [CandidateRegion {
            left: 490,
            centre: 505,
            right: 535,
            sigma_est: Some(7.0),
            sigma_pred: None,
        }];
        let (accepted, _, _) =
            discriminate_candidates(&y1, &x1, &offset_cand, &PeakFinderConfig::default());
        assert_eq!(
            accepted.len(),
            1,
            "8σ peak at ch 518 with offset apex ch 505 must be accepted, got {accepted:?}"
        );
        assert!(accepted[0].1.abs_diff(518) <= 1);

        // 2. Broad scintillator peak (N_eff <= 60, σ = 15.5 ch, ΔC ≈ 22.3, Currie ≈ 4.4) must not
        // lose baseline sideband support in `refined_singlet_deviance`.
        let n2 = 1_024usize;
        let x2: Vec<f64> = (0..n2).map(|i| (i as f64).mul_add(3.0, 5.0)).collect();
        let mut y2 = vec![20.0_f64; n2];
        y2[..8].fill(0.0);
        for &(mu_ch, amp, sig) in &[
            (90.0_f64, 550.0_f64, 6.5_f64),
            (280.0, 480.0, 9.5),
            (540.0, 420.0, 12.5),
            // High-E broad peak at ch 850 (σ = 15.5 ch): Pass-1 ΔC ≈ 22.3 >= 20.25 on N_eff <= 60
            (850.0, 6.6, 15.5),
        ] {
            let lo = (mu_ch as usize).saturating_sub((5.0 * sig).ceil() as usize);
            let hi = ((mu_ch as usize) + (5.0 * sig).ceil() as usize).min(n2 - 1);
            for (i, slot) in y2.iter_mut().enumerate().take(hi + 1).skip(lo) {
                let z = (i as f64 - mu_ch) / sig;
                *slot = amp.mul_add((-0.5 * z * z).exp(), *slot);
            }
        }
        for yi in &mut y2 {
            *yi = yi.round();
        }
        let res_broad = find_peaks_with_config(&y2, &x2, &PeakFinderConfig::default()).unwrap();
        assert!(
            res_broad
                .peaks
                .iter()
                .any(|&(_, c, _)| c.abs_diff(850) <= 3),
            "expected broad σ=15.5 ch peak at ch 850 on N_eff<=60 scintillator to be retained, got {:?}",
            res_broad.peaks
        );
    }

    #[test]
    fn pass2_concave_continuum_rescue_recovers_steep_slope_peak_in_neff_gap() {
        // 16,384-channel spectrum at default sensitivity_sigma = 4.0:
        // base_dc_min = 20.25, currie_min = 4.2, look-elsewhere dc_min ≈ 26.8.
        // Steep exponential Compton continuum at ch 55 crushes linear-chord dc into [20.25, 26.8)
        // while snr_currie >= 4.2 (skipping Pass-1 rescue) and true concave-continuum dc > 150.
        let n = 16_384usize;
        let x: Vec<f64> = (0..n).map(|i| (i as f64).mul_add(0.2, 5.0)).collect();
        let mut y = vec![20.0_f64; n];
        y[..15].fill(0.0);
        for (i, slot) in y.iter_mut().enumerate().skip(15) {
            let d = (i - 15) as f64;
            *slot = 12_000.0_f64.mul_add((-d / 22.0).exp(), *slot);
        }
        for &(mu_ch, amp, sig) in &[
            (55.35_f64, 415.0_f64, 4.0_f64),
            (1_500.35, 500.0, 4.0),
            (6_000.35, 450.0, 4.5),
            (12_000.35, 400.0, 5.0),
        ] {
            let center = mu_ch.round() as usize;
            let span = (6.0 * sig).ceil() as usize;
            let lo = center.saturating_sub(span);
            let hi = (center + span).min(n - 1);
            for (i, slot) in y.iter_mut().enumerate().take(hi + 1).skip(lo) {
                let z = (i as f64 - mu_ch) / sig;
                *slot = amp.mul_add((-0.5 * z * z).exp(), *slot);
            }
        }
        for yi in &mut y {
            *yi = yi.round();
        }

        let cands = [
            CandidateRegion {
                left: 42,
                centre: 55,
                right: 68,
                sigma_est: Some(4.0),
                sigma_pred: Some(4.0),
            },
            CandidateRegion {
                left: 1_485,
                centre: 1_500,
                right: 1_515,
                sigma_est: Some(4.0),
                sigma_pred: Some(4.0),
            },
            CandidateRegion {
                left: 5_984,
                centre: 6_000,
                right: 6_016,
                sigma_est: Some(4.5),
                sigma_pred: Some(4.5),
            },
            CandidateRegion {
                left: 11_982,
                centre: 12_000,
                right: 12_018,
                sigma_est: Some(5.0),
                sigma_pred: Some(5.0),
            },
        ];
        let (accepted, _, _) =
            discriminate_candidates(&y, &x, &cands, &PeakFinderConfig::default());
        assert!(
            accepted.iter().any(|&(_, c, _)| c.abs_diff(55) <= 2),
            "expected Pass-2 concave continuum rescue to recover ch 55 peak in [base_dc_min, dc_min) gap, got {accepted:?}"
        );
    }

    #[test]
    fn compton_edge_step_null_rejects_pure_step_and_preserves_peak_on_step() {
        let n = 256usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();

        // Approximate erfc-shaped downward Compton edge at ch 90 (step = 400 -> 40, sigma = 4.0)
        // plus a real photopeak sitting on a downward step at ch 180 (step = 200 -> 40, peak = 350).
        let erfc_half = |z: f64| -> f64 {
            0.5 * super::super::cash_solver::erfc_approx(z * std::f64::consts::FRAC_1_SQRT_2)
        };

        let y: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let edge_step = 360.0 * erfc_half((xi - 90.0) / 4.0);
                let peak_step = 160.0 * erfc_half((xi - 180.0) / 4.0);
                let real_peak = 350.0 * (-0.5 * ((xi - 180.0) / 4.0).powi(2)).exp();
                (40.0 + edge_step + peak_step + real_peak).round()
            })
            .collect();

        let cands = [
            // Candidate placed directly on the pure Compton-edge knee
            CandidateRegion {
                left: 72,
                centre: 86,
                right: 108,
                sigma_est: Some(4.0),
                sigma_pred: Some(4.0),
            },
            // Candidate on the genuine photopeak sitting atop a step
            CandidateRegion {
                left: 162,
                centre: 180,
                right: 198,
                sigma_est: Some(4.0),
                sigma_pred: Some(4.0),
            },
        ];

        let (accepted, _, _) =
            discriminate_candidates(&y, &x, &cands, &PeakFinderConfig::default());
        assert!(
            accepted.iter().all(|&(_, c, _)| c.abs_diff(86) > 10),
            "pure Compton edge near ch 86..90 must be rejected by H0_step, got {accepted:?}"
        );
        assert!(
            accepted.iter().any(|&(_, c, _)| c.abs_diff(180) <= 2),
            "genuine photopeak on a downward step at ch 180 must be preserved, got {accepted:?}"
        );
    }
}
