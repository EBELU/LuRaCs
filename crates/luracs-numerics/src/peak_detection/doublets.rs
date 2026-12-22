//! Doublet resolution for broadened peak candidates:
//!
//! - **Rayleigh doublet rescue** ([`try_rayleigh_doublet_rescue`]): detects a
//!   significant secondary peak in the singlet residual with a physical saddle
//!   dip between centroids.
//! - **Sub-Sparrow blend splitting** ([`try_sub_sparrow_blend_split`]): width-constrained
//!   2-Gaussian splitting for unresolved scintillator blends whose fitted width
//!   significantly exceeds the self-calibrated detector resolution.

use super::cash_solver::{
    DoubleFit, DoubleFitBounds, DoubleFitInit, LossMode, MultiFit, fit_double_gaussian,
    fit_multi_gaussian, fit_single_gaussian, fit_tailed_single_gaussian,
};
use super::discriminator::{EvaluatedCandidate, compute_currie_snr};
use super::signal_utils::usize_to_f64;
use crate::helpers::searchsorted_left;

const LEFT_TAIL_DEVIANCE_MARGIN: f64 = 4.0;

// Left-tail (`H1_tail`) singlet guard against false splits on CZT/CdTe or HPGe tails.
const LEFT_TAIL_MAX_MINOR_AMP_RATIO: f64 = 0.45;
const MULTIPLET_MAX_LOSS_RATIO: f64 = 0.75;
const MULTIPLET_MIN_DELTA_C: f64 = 30.0;

// Iterative N >= 3 multiplet extension thresholds (`H2 -> H3 -> H4`).
const MULTIPLET_RESIDUAL_Z_MIN: f64 = 3.5;
const RAYLEIGH_BROAD_RATIO: f64 = 1.25;
const RAYLEIGH_MAX_LOSS_RATIO: f64 = 0.65;
const RAYLEIGH_MIN_AMP_RATIO: f64 = 0.08;

// Rayleigh doublet rescue thresholds.
const RAYLEIGH_MIN_DC: f64 = 40.0;
const RAYLEIGH_MIN_DELTA_C12: f64 = 25.0;
const RAYLEIGH_MIN_REDUCED_LOSS: f64 = 2.2;
const RAYLEIGH_MIN_SPLIT_SNR: f64 = 4.2;
const RAYLEIGH_RESIDUAL_Z_MIN: f64 = 3.0;
const SUB_SPARROW_MAX_WIDTH_RATIO: f64 = 2.25;
const SUB_SPARROW_MIN_AMP_RATIO: f64 = 0.14;
const SUB_SPARROW_MIN_BROAD_Z: f64 = 2.3;
const SUB_SPARROW_MIN_CONSTRAINED_DC: f64 = 9.0;
const SUB_SPARROW_MIN_DC: f64 = 120.0;

// Sub-Sparrow blend-splitting thresholds.
const SUB_SPARROW_MIN_SNR: f64 = 14.0;
const SUB_SPARROW_MIN_SPLIT_SNR: f64 = 4.5;
const SUB_SPARROW_MIN_WIDTH_RATIO: f64 = 1.18;

/// Local spectral window buffers shared across doublet-splitting routines.
#[derive(Clone, Copy)]
pub(super) struct DoubletWindow<'win> {
    pub mode: LossMode<'win>,
    pub spectrum_x: &'win [f64],
    pub u_rel: &'win [f64],
    pub y_sm3: &'win [f64],
    pub yw: &'win [f64],
}

/// Result of Rayleigh doublet or higher-order multiplet rescue (`2..=4` components).
#[derive(Debug, Clone)]
pub(super) struct MultipletRescue {
    pub centroids_x: Vec<f64>,
    pub loss: f64,
    pub sigma_u: f64,
}

/// Collect residual local maxima above `RAYLEIGH_RESIDUAL_Z_MIN` inside the singlet window
/// and non-maximum suppress strongest-first by `min_dist`.
fn collect_residual_maxima(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    min_dist: f64,
) -> Vec<(f64, f64)> {
    let m_len = win.yw.len();
    let mut residual_maxima: Vec<(f64, f64, f64)> = Vec::new();
    for idx in 1..m_len.saturating_sub(1) {
        let sm_idx = ev.lo.saturating_add(idx);
        let (Some(&ys), Some(&ys_prev), Some(&ys_next), Some(&ui)) = (
            win.y_sm3.get(sm_idx),
            win.y_sm3.get(sm_idx.saturating_sub(1)),
            win.y_sm3.get(sm_idx.saturating_add(1)),
            win.u_rel.get(idx),
        ) else {
            continue;
        };
        if ys <= ys_prev || ys < ys_next || (ui - ev.fit.mu_u).abs() < min_dist {
            continue;
        }
        let z_val = (ui - ev.fit.mu_u) / ev.fit.sigma_u;
        let m1 = ev.fit.amp.mul_add(
            (-0.5_f64 * z_val * z_val).exp(),
            ev.fit.b1.mul_add(ui, ev.fit.b0),
        );
        let denom = match win.mode {
            LossMode::PoissonCash => m1.max(1.0_f64).sqrt(),
            LossMode::GaussianWls(inv_var) => {
                let iv_i = inv_var.get(idx).copied().unwrap_or(1.0_f64);
                (1.0_f64 / iv_i.max(1e-12_f64)).sqrt()
            }
        };
        let z_res = (ys - m1) / denom;
        if z_res > RAYLEIGH_RESIDUAL_Z_MIN {
            let a_sec = (ys - ev.fit.b1.mul_add(ui, ev.fit.b0)).max(0.15_f64 * ev.fit.amp);
            residual_maxima.push((ui, a_sec, z_res));
        }
    }
    residual_maxima.sort_by(|lhs, rhs| rhs.2.total_cmp(&lhs.2));
    let mut sec_peaks: Vec<(f64, f64)> = Vec::new();
    for (ui, ai, _) in residual_maxima {
        if sec_peaks
            .iter()
            .all(|&(mu_k, _)| (ui - mu_k).abs() >= min_dist)
        {
            sec_peaks.push((ui, ai));
        }
    }
    sec_peaks
}

/// Find the strongest residual local maximum separated by at least `min_dist` from all
/// existing `peaks = [(mu_u, amp)]`, returning `(u_sec, a_sec)` when `z_res > MULTIPLET_RESIDUAL_Z_MIN`.
fn find_next_multiplet_seed(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    b0: f64,
    b1: f64,
    sigma_fit: f64,
    sigma_ref: f64,
    peaks: &[(f64, f64)],
) -> Option<(f64, f64)> {
    let m_len = win.yw.len();
    let min_dist = (2.0_f64 * sigma_ref).max(2.5_f64);
    let max_amp = peaks.iter().map(|pk| pk.1).fold(0.0_f64, f64::max);
    let mut best: Option<(f64, f64, f64)> = None;

    for idx in 1..m_len.saturating_sub(1) {
        let sm_idx = ev.lo.saturating_add(idx);
        let (Some(&ys), Some(&ys_prev), Some(&ys_next), Some(&ui)) = (
            win.y_sm3.get(sm_idx),
            win.y_sm3.get(sm_idx.saturating_sub(1)),
            win.y_sm3.get(sm_idx.saturating_add(1)),
            win.u_rel.get(idx),
        ) else {
            continue;
        };
        if ys <= ys_prev || ys < ys_next {
            continue;
        }
        if peaks.iter().any(|&(mu_k, _)| (ui - mu_k).abs() < min_dist) {
            continue;
        }
        let mut model = b1.mul_add(ui, b0);
        for &(mu_k, amp_k) in peaks {
            let z_val = (ui - mu_k) / sigma_fit;
            model = amp_k.mul_add((-0.5_f64 * z_val * z_val).exp(), model);
        }
        let denom = match win.mode {
            LossMode::PoissonCash => model.max(1.0_f64).sqrt(),
            LossMode::GaussianWls(inv_var) => {
                let iv_i = inv_var.get(idx).copied().unwrap_or(1.0_f64);
                (1.0_f64 / iv_i.max(1e-12_f64)).sqrt()
            }
        };
        let z_res = (ys - model) / denom;
        if z_res > MULTIPLET_RESIDUAL_Z_MIN && best.is_none_or(|cur| z_res > cur.2) {
            let a_sec = (ys - model).max(0.15_f64 * max_amp);
            best = Some((ui, a_sec, z_res));
        }
    }
    best.map(|(u_sec, a_sec, _)| (u_sec, a_sec))
}

/// Physical saddle-dip check on `y_sm3` between centroids `c1 < c2`.
fn has_saddle_dip(y_sm3: &[f64], c1: usize, c2: usize, base_mid: f64) -> bool {
    if c2 <= c1.saturating_add(1) {
        return false;
    }
    let (Some(&y_c1), Some(&y_c2), Some(valley_slice)) = (
        y_sm3.get(c1),
        y_sm3.get(c2),
        y_sm3.get(c1.saturating_add(1)..c2),
    ) else {
        return false;
    };
    let y_val = valley_slice.iter().copied().fold(f64::INFINITY, f64::min);
    let y_minor = y_c1.min(y_c2);
    let prom_minor = (y_minor - base_mid).max(1.0_f64);
    let dip_req = (3.0_f64 * y_val.abs().max(1.0_f64).sqrt()).max(0.18_f64 * prom_minor);
    y_minor - y_val >= dip_req
}

/// Guard against falsely splitting an asymmetric low-energy-tailed singlet (e.g. CZT/CdTe
/// hole tailing or high-count `HPGe` incomplete charge collection) into a fake left-flank doublet.
///
/// Only runs when `df` places a minor peak (`amp1 < 0.45 * amp2`) on the left flank (`mu1 < mu2`).
/// Returns `true` when the 6-parameter left-tailed singlet (`H1_tail`) fits within
/// `LEFT_TAIL_DEVIANCE_MARGIN` of the 7-parameter doublet (`H2`).
fn is_left_tailed_singlet(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    df: &DoubleFit,
    sigma_bounds: (f64, f64),
) -> bool {
    if df.amp1 >= LEFT_TAIL_MAX_MINOR_AMP_RATIO * df.amp2 {
        return false;
    }
    let Some(c_tail) = fit_tailed_single_gaussian(
        win.u_rel,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: df.sigma_u,
        },
        df.mu2_u,
        df.amp2,
        sigma_bounds,
        win.mode,
    ) else {
        return false;
    };
    c_tail <= df.loss + LEFT_TAIL_DEVIANCE_MARGIN
}

fn sub_sparrow_seeds(mu0: f64, a0: f64, sigma_exp: f64) -> [(f64, f64, f64, f64); 4] {
    [
        (
            0.50_f64.mul_add(-sigma_exp, mu0),
            0.58_f64 * a0,
            0.50_f64.mul_add(sigma_exp, mu0),
            0.58_f64 * a0,
        ),
        (
            0.38_f64.mul_add(-sigma_exp, mu0),
            0.78_f64 * a0,
            0.82_f64.mul_add(sigma_exp, mu0),
            0.36_f64 * a0,
        ),
        (
            0.82_f64.mul_add(-sigma_exp, mu0),
            0.36_f64 * a0,
            0.38_f64.mul_add(sigma_exp, mu0),
            0.78_f64 * a0,
        ),
        (
            0.85_f64.mul_add(-sigma_exp, mu0),
            0.55_f64 * a0,
            0.85_f64.mul_add(sigma_exp, mu0),
            0.55_f64 * a0,
        ),
    ]
}

/// Direct `H1 -> H3 (-> H4)` path when at least 2 well-separated residual maxima flank the apex.
fn try_direct_higher_multiplet(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    sec_peaks: &[(f64, f64)],
    sigma_ref: f64,
    multi_bounds: DoubleFitBounds,
    split_snr_min: f64,
) -> Option<MultipletRescue> {
    let [sec0, sec1, ..] = sec_peaks else {
        return None;
    };
    let seeds3 = [(ev.fit.mu_u, ev.fit.amp), *sec0, *sec1];
    let mf3 = fit_multi_gaussian::<3, 9>(
        win.u_rel,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: sigma_ref,
        },
        &seeds3,
        multi_bounds,
        win.mode,
    )?;
    if mf3.loss > RAYLEIGH_MAX_LOSS_RATIO * ev.fit.loss {
        return None;
    }
    let cx3 = validate_multiplet_extension(win, ev, ev.fit.loss, &mf3, split_snr_min)?;

    let mut cur_sigma = mf3.sigma_u;
    let mut cur_loss = mf3.loss;
    let mut cur_centroids_x = cx3;

    if let [pk0, pk1, pk2] = mf3.peaks.as_slice()
        && let Some((u4, a4)) =
            find_next_multiplet_seed(win, ev, mf3.b0, mf3.b1, mf3.sigma_u, sigma_ref, &mf3.peaks)
    {
        let seeds4 = [*pk0, *pk1, *pk2, (u4, a4)];
        if let Some(mf4) = fit_multi_gaussian::<4, 11>(
            win.u_rel,
            win.yw,
            DoubleFitInit {
                b0: mf3.b0,
                b1: mf3.b1,
                sigma: sigma_ref,
            },
            &seeds4,
            multi_bounds,
            win.mode,
        ) && let Some(cx4) = validate_multiplet_extension(win, ev, cur_loss, &mf4, split_snr_min)
        {
            cur_sigma = mf4.sigma_u;
            cur_loss = mf4.loss;
            cur_centroids_x = cx4;
        }
    }

    Some(MultipletRescue {
        centroids_x: cur_centroids_x,
        loss: cur_loss,
        sigma_u: cur_sigma,
    })
}

/// Attempt resolved Rayleigh doublet rescue on a broadened or high-residual singlet.
pub(super) fn try_rayleigh_doublet_rescue(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    sigma_exp: Option<f64>,
    currie_min: f64,
) -> Option<(DoubleFit, f64, f64)> {
    let m_len = win.yw.len();
    let dof = usize_to_f64(m_len.saturating_sub(5).max(1));
    let rchi = ev.fit.loss / dof;
    let broad = sigma_exp.is_some_and(|se| ev.fit.sigma_u > RAYLEIGH_BROAD_RATIO * se);
    if ev.dc < RAYLEIGH_MIN_DC || (rchi < RAYLEIGH_MIN_REDUCED_LOSS && !broad) {
        return None;
    }

    let sigma_ref = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let min_dist = (2.0_f64 * sigma_ref).max(2.5_f64);
    let sec_peaks = collect_residual_maxima(win, ev, min_dist);
    let &(u_sec, a_sec) = sec_peaks.first()?;
    let seeds = [(ev.fit.mu_u, ev.fit.amp, u_sec, a_sec)];

    let (Some(&u_first), Some(&u_last)) = (win.u_rel.first(), win.u_rel.last()) else {
        return None;
    };
    let du = (u_last - u_first).max(4.0_f64);
    let df = fit_double_gaussian(
        win.u_rel,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: sigma_ref,
        },
        &seeds,
        DoubleFitBounds {
            sigma: (0.55_f64, (0.35_f64 * du).max(1.0_f64)),
            sep_sigma: (2.2_f64, 8.0_f64),
            min_abs_sep: 2.8_f64,
        },
        win.mode,
    )?;

    let dc12 = ev.fit.loss - df.loss;
    let a_min = df.amp1.min(df.amp2);
    let a_max = df.amp1.max(df.amp2);
    if dc12 < RAYLEIGH_MIN_DELTA_C12
        || df.loss > RAYLEIGH_MAX_LOSS_RATIO * ev.fit.loss
        || a_min < RAYLEIGH_MIN_AMP_RATIO * a_max
    {
        return None;
    }

    let snr1 = compute_currie_snr(
        win.u_rel, df.b0, df.b1, 0.0_f64, df.amp1, df.mu1_u, df.sigma_u, win.mode,
    );
    let snr2 = compute_currie_snr(
        win.u_rel, df.b0, df.b1, 0.0_f64, df.amp2, df.mu2_u, df.sigma_u, win.mode,
    );
    let split_snr_min = currie_min.max(RAYLEIGH_MIN_SPLIT_SNR);
    if snr1 < split_snr_min || snr2 < split_snr_min {
        return None;
    }

    let (Some(&x_ap), Some(&x_lo), Some(&x_hi)) = (
        win.spectrum_x.get(ev.apex),
        win.spectrum_x.get(ev.lo),
        win.spectrum_x.get(ev.hi),
    ) else {
        return None;
    };
    let mu1_x = df.mu1_u.mul_add(ev.dx_c, x_ap);
    let mu2_x = df.mu2_u.mul_add(ev.dx_c, x_ap);
    let last_idx = win.spectrum_x.len().saturating_sub(1);
    let c1 = searchsorted_left(win.spectrum_x, mu1_x).min(last_idx);
    let c2 = searchsorted_left(win.spectrum_x, mu2_x).min(last_idx);
    if c2 <= c1.saturating_add(1) || mu1_x < x_lo || mu2_x > x_hi {
        return None;
    }

    // INVARIANT: Rayleigh doublet rescue requires a statistically significant
    // physical saddle dip on `y_sm3` between the two centroids so singlets or
    // shoulders without a valley are never split by this path.
    let base_mid = df.b1.mul_add(f64::midpoint(df.mu1_u, df.mu2_u), df.b0);
    if !has_saddle_dip(win.y_sm3, c1, c2, base_mid) {
        return None;
    }

    if is_left_tailed_singlet(win, ev, &df, (0.55_f64, (0.35_f64 * du).max(1.0_f64))) {
        return None;
    }

    Some((df, mu1_x, mu2_x))
}

/// Attempt resolved Rayleigh doublet rescue (`H1 -> H2`), then greedily extend to
/// triplets (`H2 -> H3`) and quadruplets (`H3 -> H4`) when statistically significant
/// residual peaks with physical saddle dips remain inside the window.
pub(super) fn try_rayleigh_multiplet_rescue(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    sigma_exp: Option<f64>,
    extrap_margin: f64,
    currie_min: f64,
) -> Option<MultipletRescue> {
    let m_len = win.yw.len();
    let dof = usize_to_f64(m_len.saturating_sub(5).max(1));
    let rchi = ev.fit.loss / dof;
    let broad = sigma_exp.is_some_and(|se| ev.fit.sigma_u > RAYLEIGH_BROAD_RATIO * se);
    if ev.dc < RAYLEIGH_MIN_DC || (rchi < RAYLEIGH_MIN_REDUCED_LOSS && !broad) {
        return None;
    }

    let sigma_ref = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let min_dist = (2.0_f64 * sigma_ref).max(2.5_f64);
    let sec_peaks = collect_residual_maxima(win, ev, min_dist);
    if sec_peaks.is_empty() {
        return None;
    }

    let split_snr_min = currie_min.max(RAYLEIGH_MIN_SPLIT_SNR);
    let (Some(&u_first), Some(&u_last)) = (win.u_rel.first(), win.u_rel.last()) else {
        return None;
    };
    let du = (u_last - u_first).max(4.0_f64);
    let sig_hi_multi = sigma_exp.map_or_else(
        || (0.35_f64 * du).max(1.0_f64),
        |se| {
            (2.0_f64 * (1.0_f64 + extrap_margin) * se)
                .min((0.35_f64 * du).max(1.0_f64))
                .max(0.8_f64)
        },
    );
    let multi_bounds = DoubleFitBounds {
        sigma: (0.55_f64, sig_hi_multi),
        sep_sigma: (2.0_f64, 8.0_f64),
        min_abs_sep: 2.5_f64,
    };

    // Direct H1 -> H3 (-> H4) path when >= 2 well-separated residual maxima flank the apex
    // (avoids forcing an intermediate H2 fit to straddle 3 peaks with 2 Gaussians).
    if sec_peaks.len() >= 2
        && let Some(rescue) =
            try_direct_higher_multiplet(win, ev, &sec_peaks, sigma_ref, multi_bounds, split_snr_min)
    {
        return Some(rescue);
    }

    // Standard Rayleigh doublet rescue (`H1 -> H2`), with greedy H2 -> H3 fallback if
    // a third peak was masked under H1's broad wings.
    let (df, mu1_x, mu2_x) = try_rayleigh_doublet_rescue(win, ev, sigma_exp, currie_min)?;
    let peaks2 = [(df.mu1_u, df.amp1), (df.mu2_u, df.amp2)];
    if let Some((u3, a3)) =
        find_next_multiplet_seed(win, ev, df.b0, df.b1, df.sigma_u, sigma_ref, &peaks2)
    {
        let seeds3 = [peaks2[0], peaks2[1], (u3, a3)];
        if let Some(mf3) = fit_multi_gaussian::<3, 9>(
            win.u_rel,
            win.yw,
            DoubleFitInit {
                b0: df.b0,
                b1: df.b1,
                sigma: sigma_ref,
            },
            &seeds3,
            multi_bounds,
            win.mode,
        ) && let Some(cx3) = validate_multiplet_extension(win, ev, df.loss, &mf3, split_snr_min)
        {
            return Some(MultipletRescue {
                centroids_x: cx3,
                loss: mf3.loss,
                sigma_u: mf3.sigma_u,
            });
        }
    }

    Some(MultipletRescue {
        centroids_x: vec![mu1_x, mu2_x],
        loss: df.loss,
        sigma_u: df.sigma_u,
    })
}

/// Attempt width-constrained 2-Gaussian splitting on an unresolved sub-Sparrow scintillator blend.
pub(super) fn try_sub_sparrow_blend_split(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    sigma_exp: f64,
) -> Option<(DoubleFit, f64, f64)> {
    if ev.snr_currie < SUB_SPARROW_MIN_SNR || ev.dc < SUB_SPARROW_MIN_DC {
        return None;
    }
    let ratio = ev.fit.sigma_u / sigma_exp.max(1e-6_f64);
    // Mixture of two Gaussians at Δμ = 0.85..2.0σ shows clear broadening >= 1.18 * sigma_exp.
    if !(SUB_SPARROW_MIN_WIDTH_RATIO..=SUB_SPARROW_MAX_WIDTH_RATIO).contains(&ratio) {
        return None;
    }
    let se_abs = (ev.fit.sigma_u * ev.fit.se_sigma_rel).max(1e-6_f64);
    let z_broad = (ev.fit.sigma_u - sigma_exp) / se_abs;
    if z_broad < SUB_SPARROW_MIN_BROAD_Z {
        return None;
    }

    // INVARIANT: Sub-Sparrow splitting compares a tightly width-locked singlet
    // (`[0.98, 1.02] * sigma_exp`) against a width-constrained 2-Gaussian model
    // (`[0.88, 1.08] * sigma_exp`) to prevent over-fitting singlets with arbitrary widths.
    let sf_con = fit_single_gaussian(
        win.u_rel,
        win.yw,
        sigma_exp,
        (0.98_f64 * sigma_exp, 1.02_f64 * sigma_exp),
        win.mode,
    );
    let seeds = sub_sparrow_seeds(ev.fit.mu_u, ev.fit.amp, sigma_exp);

    let df = fit_double_gaussian(
        win.u_rel,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: sigma_exp,
        },
        &seeds,
        DoubleFitBounds {
            sigma: (0.88_f64 * sigma_exp, 1.08_f64 * sigma_exp),
            sep_sigma: (0.75_f64, 2.20_f64),
            min_abs_sep: 2.0_f64,
        },
        win.mode,
    )?;

    let dc_con = sf_con.loss - df.loss;
    let dof2 = usize_to_f64(win.yw.len().saturating_sub(7).max(1));
    let rchi2 = df.loss / dof2;
    let a_min = df.amp1.min(df.amp2);
    let a_max = df.amp1.max(df.amp2);
    if dc_con < SUB_SPARROW_MIN_CONSTRAINED_DC
        || (rchi2 > 3.2_f64 && df.loss > 0.78_f64 * sf_con.loss)
        || df.loss > ev.fit.loss + 2.5_f64
        || a_min < SUB_SPARROW_MIN_AMP_RATIO * a_max
    {
        return None;
    }

    let snr1 = compute_currie_snr(
        win.u_rel, df.b0, df.b1, 0.0_f64, df.amp1, df.mu1_u, df.sigma_u, win.mode,
    );
    let snr2 = compute_currie_snr(
        win.u_rel, df.b0, df.b1, 0.0_f64, df.amp2, df.mu2_u, df.sigma_u, win.mode,
    );
    if snr1 < SUB_SPARROW_MIN_SPLIT_SNR || snr2 < SUB_SPARROW_MIN_SPLIT_SNR {
        return None;
    }

    let (Some(&x_ap), Some(&x_lo), Some(&x_hi)) = (
        win.spectrum_x.get(ev.apex),
        win.spectrum_x.get(ev.lo),
        win.spectrum_x.get(ev.hi),
    ) else {
        return None;
    };
    let mu1_x = df.mu1_u.mul_add(ev.dx_c, x_ap);
    let mu2_x = df.mu2_u.mul_add(ev.dx_c, x_ap);
    let last_idx = win.spectrum_x.len().saturating_sub(1);
    let c1 = searchsorted_left(win.spectrum_x, mu1_x).min(last_idx);
    let c2 = searchsorted_left(win.spectrum_x, mu2_x).min(last_idx);
    if c2 < c1.saturating_add(2) || mu1_x < x_lo || mu2_x > x_hi {
        return None;
    }

    if is_left_tailed_singlet(win, ev, &df, (0.85_f64 * sigma_exp, 1.12_f64 * sigma_exp)) {
        return None;
    }

    Some((df, mu1_x, mu2_x))
}

/// Validate a fitted `K`-peak multiplet against deviance improvement, Currie SNR,
/// amplitude ratio, and physical saddle dips between every adjacent pair.
fn validate_multiplet_extension(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    prev_loss: f64,
    mf: &MultiFit,
    split_snr_min: f64,
) -> Option<Vec<f64>> {
    let dc_add = prev_loss - mf.loss;
    if dc_add < MULTIPLET_MIN_DELTA_C || mf.loss > MULTIPLET_MAX_LOSS_RATIO * prev_loss {
        return None;
    }
    let a_min = mf.peaks.iter().map(|pk| pk.1).fold(f64::INFINITY, f64::min);
    let a_max = mf.peaks.iter().map(|pk| pk.1).fold(0.0_f64, f64::max);
    if a_min < RAYLEIGH_MIN_AMP_RATIO * a_max {
        return None;
    }

    let (Some(&x_ap), Some(&x_lo), Some(&x_hi)) = (
        win.spectrum_x.get(ev.apex),
        win.spectrum_x.get(ev.lo),
        win.spectrum_x.get(ev.hi),
    ) else {
        return None;
    };
    let last_idx = win.spectrum_x.len().saturating_sub(1);
    let mut centroids_x = Vec::with_capacity(mf.peaks.len());
    let mut c_indices = Vec::with_capacity(mf.peaks.len());
    for &(mu_u, amp) in &mf.peaks {
        let snr = compute_currie_snr(
            win.u_rel, mf.b0, mf.b1, 0.0_f64, amp, mu_u, mf.sigma_u, win.mode,
        );
        if snr < split_snr_min {
            return None;
        }
        let mu_x = mu_u.mul_add(ev.dx_c, x_ap);
        if mu_x < x_lo || mu_x > x_hi {
            return None;
        }
        centroids_x.push(mu_x);
        c_indices.push(searchsorted_left(win.spectrum_x, mu_x).min(last_idx));
    }

    // Require a physical saddle dip between every adjacent pair of centroids.
    for (pair_idx, win_c) in c_indices.windows(2).enumerate() {
        let [c1, c2] = *win_c else {
            return None;
        };
        let (Some(pk_a), Some(pk_b)) = (
            mf.peaks.get(pair_idx),
            mf.peaks.get(pair_idx.saturating_add(1)),
        ) else {
            return None;
        };
        let base_mid = mf.b1.mul_add(f64::midpoint(pk_a.0, pk_b.0), mf.b0);
        if !has_saddle_dip(win.y_sm3, c1, c2, base_mid) {
            return None;
        }
    }

    Some(centroids_x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peak_detection::cash_solver::{fit_null_continuum, left_emg_tail};
    use crate::peak_detection::signal_utils::smooth_binomial;

    fn make_eval(
        x_axis: &[f64],
        counts: &[f64],
        lo: usize,
        apex: usize,
        hi: usize,
        sigma: f64,
    ) -> (Vec<f64>, EvaluatedCandidate) {
        let x_ap = x_axis.get(apex).copied().expect("apex out of range");
        let x_win = x_axis.get(lo..=hi).ok_or("x window out of range").unwrap();
        let yw = counts.get(lo..=hi).ok_or("y window out of range").unwrap();
        let u_rel: Vec<f64> = x_win.iter().map(|&xi| xi - x_ap).collect();
        let (_, _, c0) = fit_null_continuum(&u_rel, yw, LossMode::PoissonCash);
        let sf = fit_single_gaussian(
            &u_rel,
            yw,
            sigma,
            (0.50_f64, 20.0_f64),
            LossMode::PoissonCash,
        );
        let ev = EvaluatedCandidate {
            lo,
            clipped_l: false,
            apex,
            hi,
            dx_c: 1.0_f64,
            fit: sf,
            c0,
            dc: (c0 - sf.loss).max(0.0_f64),
            snr_currie: compute_currie_snr(
                &u_rel,
                sf.b0,
                sf.b1,
                0.0_f64,
                sf.amp,
                sf.mu_u,
                sf.sigma_u,
                LossMode::PoissonCash,
            ),
            mu_x: x_ap + sf.mu_u,
            sig_x: sf.sigma_u,
            sigma_pred: Some(sigma),
        };
        (u_rel, ev)
    }

    #[test]
    fn left_tail_guard_preserves_czt_tailed_singlet_and_splits_true_left_doublet() {
        let len = 160_usize;
        let x_axis: Vec<f64> = (0..len).map(usize_to_f64).collect();
        let sigma = 4.0_f64;

        // 1. CZT-like left-tailed singlet at ch 90 (Gaussian + strong low-energy EMG tail).
        let y_tailed: Vec<f64> = x_axis
            .iter()
            .map(|&xi| {
                let z_val = (xi - 90.0_f64) / sigma;
                let gauss = 1_200.0_f64 * (-0.5_f64 * z_val * z_val).exp();
                let tail = 550.0_f64 * left_emg_tail(z_val, 0.70_f64);
                (30.0_f64 + gauss + tail).round()
            })
            .collect();
        let y_sm3_t = smooth_binomial(&y_tailed, 1);
        let (lo, apex, hi) = (55_usize, 90_usize, 115_usize);
        let (u_t, ev_t) = make_eval(&x_axis, &y_tailed, lo, apex, hi, sigma);
        let yw_t = y_tailed
            .get(lo..=hi)
            .ok_or("tailed window out of range")
            .unwrap();
        let win_t = DoubletWindow {
            mode: LossMode::PoissonCash,
            spectrum_x: &x_axis,
            u_rel: &u_t,
            y_sm3: &y_sm3_t,
            yw: yw_t,
        };
        assert!(
            try_sub_sparrow_blend_split(win_t, &ev_t, sigma).is_none(),
            "CZT left-tailed singlet must not be falsely split by sub-Sparrow"
        );
        assert!(
            try_rayleigh_doublet_rescue(win_t, &ev_t, Some(sigma), 4.2_f64).is_none(),
            "CZT left-tailed singlet must not be falsely split by Rayleigh rescue"
        );

        // 2. Genuine left-flank doublet: minor peak (32% amp) at ch 75 + main peak at ch 90 (sep = 3.75σ).
        let y_dbl: Vec<f64> = x_axis
            .iter()
            .map(|&xi| {
                let p1 = 380.0_f64 * (-0.5_f64 * ((xi - 75.0_f64) / sigma).powi(2)).exp();
                let p2 = 1_200.0_f64 * (-0.5_f64 * ((xi - 90.0_f64) / sigma).powi(2)).exp();
                (30.0_f64 + p1 + p2).round()
            })
            .collect();
        let y_sm3_d = smooth_binomial(&y_dbl, 1);
        let (u_d, ev_d) = make_eval(&x_axis, &y_dbl, lo, apex, hi, sigma);
        let yw_d = y_dbl
            .get(lo..=hi)
            .ok_or("doublet window out of range")
            .unwrap();
        let win_d = DoubletWindow {
            mode: LossMode::PoissonCash,
            spectrum_x: &x_axis,
            u_rel: &u_d,
            y_sm3: &y_sm3_d,
            yw: yw_d,
        };
        let split = try_rayleigh_doublet_rescue(win_d, &ev_d, Some(sigma), 4.2_f64);
        assert!(
            split.is_some(),
            "genuine 32%-amplitude left-flank doublet must still split under Rayleigh rescue"
        );
    }

    #[test]
    fn rayleigh_multiplet_rescue_resolves_synthetic_triplet() {
        let len = 160_usize;
        let x_axis: Vec<f64> = (0..len).map(usize_to_f64).collect();
        let sigma = 3.0_f64;
        // Three peaks inside one broad ROI at ch 62, 74, 86 (sep = 4.0σ each).
        let counts: Vec<f64> = x_axis
            .iter()
            .map(|&xi| {
                let p1 = 700.0_f64 * (-0.5_f64 * ((xi - 62.0_f64) / sigma).powi(2)).exp();
                let p2 = 1_100.0_f64 * (-0.5_f64 * ((xi - 74.0_f64) / sigma).powi(2)).exp();
                let p3 = 600.0_f64 * (-0.5_f64 * ((xi - 86.0_f64) / sigma).powi(2)).exp();
                (25.0_f64 + p1 + p2 + p3).round()
            })
            .collect();
        let y_sm3 = smooth_binomial(&counts, 1);
        let (lo, apex, hi) = (45_usize, 74_usize, 105_usize);
        let (u_rel, ev) = make_eval(&x_axis, &counts, lo, apex, hi, sigma);
        let yw = counts
            .get(lo..=hi)
            .ok_or("triplet window out of range")
            .unwrap();
        let win = DoubletWindow {
            mode: LossMode::PoissonCash,
            spectrum_x: &x_axis,
            u_rel: &u_rel,
            y_sm3: &y_sm3,
            yw,
        };

        let rescue = try_rayleigh_multiplet_rescue(win, &ev, Some(sigma), 0.0_f64, 4.2_f64)
            .expect("triplet cluster must be rescued");
        assert_eq!(
            rescue.centroids_x.len(),
            3,
            "expected 3 resolved triplet centroids, got {:?}",
            rescue.centroids_x
        );
        for (&got, &want) in rescue
            .centroids_x
            .iter()
            .zip([62.0_f64, 74.0_f64, 86.0_f64].iter())
        {
            assert!(
                (got - want).abs() < 0.8_f64,
                "triplet centroid mismatch: got {got:.2}, expected {want:.1}"
            );
        }
    }
}
