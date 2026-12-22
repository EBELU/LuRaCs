//! Pass 2 candidate validation: LLD ramp rejection, Rayleigh multiplet and
//! sub-Sparrow blend rescue, singlet corridor/contrast/step-null gating, and
//! refined-window deviance verification.

use super::super::cash_solver::{
    LossMode, fit_null_continuum, fit_single_gaussian, fit_step_continuum,
};
use super::super::doublets::{
    DoubletWindow, try_rayleigh_multiplet_rescue, try_sub_sparrow_blend_split,
};
use super::super::resolution::PhysicalResolution;
use super::super::signal_utils::{f64_to_usize_saturating, has_prior_left_valley, usize_to_f64};
use super::pass1::{is_concave_continuum_eligible, try_concave_continuum_upgrade};
use super::{
    EvaluatedCandidate, MIN_ROI_CHANNELS, ROI_EDGE_PADDING_CHANNELS, ROI_HALF_WIDTH_SIGMA,
    RejectionCounts, ValidatedPeak,
};
use crate::helpers::searchsorted_left;

/// Maximum deviance margin by which `H0_step` (4-parameter downward `erfc` Compton edge)
/// must match or beat `H1` (5-parameter Gaussian) to reject a candidate as a pure step.
const COMPTON_STEP_MIN_MARGIN: f64 = 0.0;
const SINGLET_HIGH_SNR_CONTRAST_BYPASS: f64 = 5.0;

// Singlet acceptance thresholds.
const SINGLET_MAX_SE_SIGMA_REL: f64 = 0.35;
const SINGLET_MIN_CONTRAST_RATIO: f64 = 0.05;
const SINGLET_MIN_SIGMA_CH: f64 = 0.60;

#[derive(Clone, Copy)]
pub(super) struct Pass2Context<'ctx> {
    pub base_dc_min: f64,
    pub currie_min: f64,
    pub dc_min: f64,
    pub i_lld: usize,
    pub inv_var_full: Option<&'ctx [f64]>,
    pub is_net_or_var: bool,
    pub ll_res: Option<&'ctx PhysicalResolution>,
    pub max_sig_ch: f64,
    pub spectrum_x: &'ctx [f64],
    pub spectrum_y: &'ctx [f64],
    pub split_blends: bool,
    pub x0: f64,
    pub x_span_all: f64,
    pub y_sm3: &'ctx [f64],
    pub y_sm5: &'ctx [f64],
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

pub(super) fn validate_pass2_candidate(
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
