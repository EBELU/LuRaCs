//! Pass 1 candidate evaluation, Currie SNR calculation, and concave-up
//! Compton-slope continuum rescue.

use super::super::cash_solver::{
    LossMode, SingleFit, fit_concave_continuum_rescue, fit_null_continuum, fit_single_gaussian,
};
use super::super::multiscale::CandidateRegion;
use super::super::signal_utils::{f64_to_usize_saturating, usize_to_f64};
use super::valley::valley_clip_and_seed;
use super::{EvaluatedCandidate, MIN_ROI_CHANNELS, RejectionCounts};

// Concave-up (`b2 >= 0`) Compton-slope continuum rescue thresholds.
const CONCAVE_MIN_BASELINE: f64 = 80.0;
const CONCAVE_MIN_REL_SLOPE: f64 = 0.45;
const CONCAVE_MIN_WINDOW_CAP_CH: f64 = 28.0;
const CONCAVE_MIN_WINDOW_FLOOR_CH: f64 = 12.0;

#[derive(Clone, Copy)]
pub(super) struct Pass1Context<'ctx> {
    pub base_dc_min: f64,
    pub currie_min: f64,
    pub dx_all: &'ctx [f64],
    pub i_lld: usize,
    pub inv_var_full: Option<&'ctx [f64]>,
    pub is_net_or_var: bool,
    pub spectrum_x: &'ctx [f64],
    pub spectrum_y: &'ctx [f64],
    pub y_sm3: &'ctx [f64],
    pub y_sm5: &'ctx [f64],
}

#[expect(
    clippy::too_many_arguments,
    reason = "Currie SNR over linear or quadratic local continuum"
)]
pub(in super::super) fn compute_currie_snr(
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

pub(super) fn evaluate_pass1_candidate(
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

/// Shared eligibility check for nested concave-up (`b2 >= 0`) Compton-slope continuum rescue.
#[inline]
pub(super) fn is_concave_continuum_eligible(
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

/// Attempt nested concave-up (`b2 > 0`) continuum rescue on steep high-count Compton slopes,
/// returning `(c0_q, fit_q, dc_q, snr_q)` when `dc_q > dc_cur`.
pub(super) fn try_concave_continuum_upgrade(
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
