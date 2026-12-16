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
pub(super) struct DoubletWindow<'a> {
    pub spectrum_x: &'a [f64],
    pub y_sm3: &'a [f64],
    pub u: &'a [f64],
    pub yw: &'a [f64],
    pub mode: LossMode<'a>,
}

/// Result of Rayleigh doublet or higher-order multiplet rescue (`2..=4` components).
#[derive(Debug, Clone)]
pub(super) struct MultipletRescue {
    pub sigma_u: f64,
    pub loss: f64,
    pub centroids_x: Vec<f64>,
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
    let min_dist = (2.0 * sigma_ref).max(2.5);
    let max_amp = peaks.iter().map(|p| p.1).fold(0.0_f64, f64::max);
    let mut best: Option<(f64, f64, f64)> = None;

    for i in 1..(m_len.saturating_sub(1)) {
        let ys = win.y_sm3[ev.lo + i];
        if ys <= win.y_sm3[ev.lo + i - 1] || ys < win.y_sm3[ev.lo + i + 1] {
            continue;
        }
        let ui = win.u[i];
        if peaks.iter().any(|&(mu_k, _)| (ui - mu_k).abs() < min_dist) {
            continue;
        }
        let mut model = b1.mul_add(ui, b0);
        for &(mu_k, amp_k) in peaks {
            let z = (ui - mu_k) / sigma_fit;
            model = amp_k.mul_add((-0.5 * z * z).exp(), model);
        }
        let denom = match win.mode {
            LossMode::PoissonCash => model.max(1.0).sqrt(),
            LossMode::GaussianWls(iv) => (1.0 / iv[i].max(1e-12)).sqrt(),
        };
        let z_res = (ys - model) / denom;
        if z_res > MULTIPLET_RESIDUAL_Z_MIN && best.is_none_or(|b| z_res > b.2) {
            let a_sec = (ys - model).max(0.15 * max_amp);
            best = Some((ui, a_sec, z_res));
        }
    }
    best.map(|(u_sec, a_sec, _)| (u_sec, a_sec))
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
        win.u,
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

/// Attempt resolved Rayleigh doublet rescue on a broadened or high-residual singlet.
pub(super) fn try_rayleigh_doublet_rescue(
    win: DoubletWindow<'_>,
    ev: &EvaluatedCandidate,
    sigma_exp: Option<f64>,
    currie_min: f64,
) -> Option<(DoubleFit, f64, f64)> {
    let m_len = win.yw.len();
    let dof = m_len.saturating_sub(5).max(1) as f64;
    let rchi = ev.fit.loss / dof;
    let broad = sigma_exp.is_some_and(|se| ev.fit.sigma_u > RAYLEIGH_BROAD_RATIO * se);
    if ev.dc < RAYLEIGH_MIN_DC || (rchi < RAYLEIGH_MIN_REDUCED_LOSS && !broad) {
        return None;
    }

    let sigma_ref = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let min_dist = (2.0 * sigma_ref).max(2.5);
    let mut best_sec: Option<(usize, f64, f64)> = None;
    for i in 1..(m_len.saturating_sub(1)) {
        let ys = win.y_sm3[ev.lo + i];
        if ys <= win.y_sm3[ev.lo + i - 1] || ys < win.y_sm3[ev.lo + i + 1] {
            continue;
        }
        let ui = win.u[i];
        if (ui - ev.fit.mu_u).abs() < min_dist {
            continue;
        }
        let z = (ui - ev.fit.mu_u) / ev.fit.sigma_u;
        let m1 = ev
            .fit
            .amp
            .mul_add((-0.5 * z * z).exp(), ev.fit.b1.mul_add(ui, ev.fit.b0));
        let denom = match win.mode {
            LossMode::PoissonCash => m1.max(1.0).sqrt(),
            LossMode::GaussianWls(iv) => (1.0 / iv[i].max(1e-12)).sqrt(),
        };
        let z_res = (ys - m1) / denom;
        if z_res > RAYLEIGH_RESIDUAL_Z_MIN && best_sec.is_none_or(|b| z_res > b.2) {
            best_sec = Some((i, ys - ev.fit.b1.mul_add(ui, ev.fit.b0), z_res));
        }
    }
    let (sec_i, sec_net, _) = best_sec?;
    let u_sec = win.u[sec_i];
    let a_sec = sec_net.max(0.15 * ev.fit.amp);
    let seeds = [(ev.fit.mu_u, ev.fit.amp, u_sec, a_sec)];

    let du = (win.u[m_len - 1] - win.u[0]).max(4.0);
    let df = fit_double_gaussian(
        win.u,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: sigma_ref,
        },
        &seeds,
        DoubleFitBounds {
            sigma: (0.55, (0.35 * du).max(1.0)),
            sep_sigma: (2.2, 8.0),
            min_abs_sep: 2.8,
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
        win.u, df.b0, df.b1, 0.0, df.amp1, df.mu1_u, df.sigma_u, win.mode,
    );
    let snr2 = compute_currie_snr(
        win.u, df.b0, df.b1, 0.0, df.amp2, df.mu2_u, df.sigma_u, win.mode,
    );
    let split_snr_min = currie_min.max(RAYLEIGH_MIN_SPLIT_SNR);
    if snr1 < split_snr_min || snr2 < split_snr_min {
        return None;
    }

    let mu1_x = df.mu1_u.mul_add(ev.dx_c, win.spectrum_x[ev.apex]);
    let mu2_x = df.mu2_u.mul_add(ev.dx_c, win.spectrum_x[ev.apex]);
    let n = win.spectrum_x.len();
    let c1 = searchsorted_left(win.spectrum_x, mu1_x).min(n - 1);
    let c2 = searchsorted_left(win.spectrum_x, mu2_x).min(n - 1);
    if c2 <= c1 + 1 || mu1_x < win.spectrum_x[ev.lo] || mu2_x > win.spectrum_x[ev.hi] {
        return None;
    }

    // INVARIANT: Rayleigh doublet rescue requires a statistically significant
    // physical saddle dip on `y_sm3` between the two centroids so singlets or
    // shoulders without a valley are never split by this path.
    let y_val = win.y_sm3[c1 + 1..c2]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let y_minor = win.y_sm3[c1].min(win.y_sm3[c2]);
    let base_mid = df.b1.mul_add(0.5 * (df.mu1_u + df.mu2_u), df.b0);
    let prom_minor = (y_minor - base_mid).max(1.0);
    let dip_req = (3.0 * y_val.abs().max(1.0).sqrt()).max(0.18 * prom_minor);
    if y_minor - y_val < dip_req {
        return None;
    }

    if is_left_tailed_singlet(win, ev, &df, (0.55, (0.35 * du).max(1.0))) {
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
    let dof = m_len.saturating_sub(5).max(1) as f64;
    let rchi = ev.fit.loss / dof;
    let broad = sigma_exp.is_some_and(|se| ev.fit.sigma_u > RAYLEIGH_BROAD_RATIO * se);
    if ev.dc < RAYLEIGH_MIN_DC || (rchi < RAYLEIGH_MIN_REDUCED_LOSS && !broad) {
        return None;
    }

    let sigma_ref = sigma_exp.unwrap_or(ev.fit.sigma_u);
    let min_dist = (2.0 * sigma_ref).max(2.5);
    let mut residual_maxima: Vec<(f64, f64, f64)> = Vec::new();
    for i in 1..(m_len.saturating_sub(1)) {
        let ys = win.y_sm3[ev.lo + i];
        if ys <= win.y_sm3[ev.lo + i - 1] || ys < win.y_sm3[ev.lo + i + 1] {
            continue;
        }
        let ui = win.u[i];
        if (ui - ev.fit.mu_u).abs() < min_dist {
            continue;
        }
        let z = (ui - ev.fit.mu_u) / ev.fit.sigma_u;
        let m1 = ev
            .fit
            .amp
            .mul_add((-0.5 * z * z).exp(), ev.fit.b1.mul_add(ui, ev.fit.b0));
        let denom = match win.mode {
            LossMode::PoissonCash => m1.max(1.0).sqrt(),
            LossMode::GaussianWls(iv) => (1.0 / iv[i].max(1e-12)).sqrt(),
        };
        let z_res = (ys - m1) / denom;
        if z_res > RAYLEIGH_RESIDUAL_Z_MIN {
            let a_sec = (ys - ev.fit.b1.mul_add(ui, ev.fit.b0)).max(0.15 * ev.fit.amp);
            residual_maxima.push((ui, a_sec, z_res));
        }
    }
    if residual_maxima.is_empty() {
        return None;
    }
    // Non-maximum suppress residual maxima strongest-first by `min_dist`.
    residual_maxima.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut sec_peaks: Vec<(f64, f64)> = Vec::new();
    for (ui, ai, _) in residual_maxima {
        if sec_peaks
            .iter()
            .all(|&(mu_k, _)| (ui - mu_k).abs() >= min_dist)
        {
            sec_peaks.push((ui, ai));
        }
    }

    let split_snr_min = currie_min.max(RAYLEIGH_MIN_SPLIT_SNR);
    let du = (win.u[m_len - 1] - win.u[0]).max(4.0);
    let sig_hi_multi = sigma_exp.map_or_else(
        || (0.35 * du).max(1.0),
        |se| {
            (2.0 * (1.0 + extrap_margin) * se)
                .min((0.35 * du).max(1.0))
                .max(0.8)
        },
    );
    let multi_bounds = DoubleFitBounds {
        sigma: (0.55, sig_hi_multi),
        sep_sigma: (2.0, 8.0),
        min_abs_sep: 2.5,
    };

    // Direct H1 -> H3 (-> H4) path when >= 2 well-separated residual maxima flank the apex
    // (avoids forcing an intermediate H2 fit to straddle 3 peaks with 2 Gaussians).
    if sec_peaks.len() >= 2 {
        let seeds3 = [(ev.fit.mu_u, ev.fit.amp), sec_peaks[0], sec_peaks[1]];
        if let Some(mf3) = fit_multi_gaussian::<3, 9>(
            win.u,
            win.yw,
            DoubleFitInit {
                b0: ev.fit.b0,
                b1: ev.fit.b1,
                sigma: sigma_ref,
            },
            &seeds3,
            multi_bounds,
            win.mode,
        ) && mf3.loss <= RAYLEIGH_MAX_LOSS_RATIO * ev.fit.loss
            && let Some(cx3) =
                validate_multiplet_extension(win, ev, ev.fit.loss, &mf3, split_snr_min)
        {
            let mut cur_sigma = mf3.sigma_u;
            let mut cur_loss = mf3.loss;
            let mut cur_centroids_x = cx3;

            if let Some((u4, a4)) = find_next_multiplet_seed(
                win,
                ev,
                mf3.b0,
                mf3.b1,
                mf3.sigma_u,
                sigma_ref,
                &mf3.peaks,
            ) {
                let seeds4 = [mf3.peaks[0], mf3.peaks[1], mf3.peaks[2], (u4, a4)];
                if let Some(mf4) = fit_multi_gaussian::<4, 11>(
                    win.u,
                    win.yw,
                    DoubleFitInit {
                        b0: mf3.b0,
                        b1: mf3.b1,
                        sigma: sigma_ref,
                    },
                    &seeds4,
                    multi_bounds,
                    win.mode,
                ) && let Some(cx4) =
                    validate_multiplet_extension(win, ev, cur_loss, &mf4, split_snr_min)
                {
                    cur_sigma = mf4.sigma_u;
                    cur_loss = mf4.loss;
                    cur_centroids_x = cx4;
                }
            }

            return Some(MultipletRescue {
                sigma_u: cur_sigma,
                loss: cur_loss,
                centroids_x: cur_centroids_x,
            });
        }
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
            win.u,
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
                sigma_u: mf3.sigma_u,
                loss: mf3.loss,
                centroids_x: cx3,
            });
        }
    }

    Some(MultipletRescue {
        sigma_u: df.sigma_u,
        loss: df.loss,
        centroids_x: vec![mu1_x, mu2_x],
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
    let ratio = ev.fit.sigma_u / sigma_exp.max(1e-6);
    // Mixture of two Gaussians at Δμ = 0.85..2.0σ shows clear broadening >= 1.18 * sigma_exp.
    if !(SUB_SPARROW_MIN_WIDTH_RATIO..=SUB_SPARROW_MAX_WIDTH_RATIO).contains(&ratio) {
        return None;
    }
    let se_abs = (ev.fit.sigma_u * ev.fit.se_sigma_rel).max(1e-6);
    let z_broad = (ev.fit.sigma_u - sigma_exp) / se_abs;
    if z_broad < SUB_SPARROW_MIN_BROAD_Z {
        return None;
    }

    // INVARIANT: Sub-Sparrow splitting compares a tightly width-locked singlet
    // (`[0.98, 1.02] * sigma_exp`) against a width-constrained 2-Gaussian model
    // (`[0.88, 1.08] * sigma_exp`) to prevent over-fitting singlets with arbitrary widths.
    let sf_con = fit_single_gaussian(
        win.u,
        win.yw,
        sigma_exp,
        (0.98 * sigma_exp, 1.02 * sigma_exp),
        win.mode,
    );
    let mu0 = ev.fit.mu_u;
    let a0 = ev.fit.amp;
    let seeds = [
        (
            0.50f64.mul_add(-sigma_exp, mu0),
            0.58 * a0,
            0.50f64.mul_add(sigma_exp, mu0),
            0.58 * a0,
        ),
        (
            0.38f64.mul_add(-sigma_exp, mu0),
            0.78 * a0,
            0.82f64.mul_add(sigma_exp, mu0),
            0.36 * a0,
        ),
        (
            0.82f64.mul_add(-sigma_exp, mu0),
            0.36 * a0,
            0.38f64.mul_add(sigma_exp, mu0),
            0.78 * a0,
        ),
        (
            0.85f64.mul_add(-sigma_exp, mu0),
            0.55 * a0,
            0.85f64.mul_add(sigma_exp, mu0),
            0.55 * a0,
        ),
    ];

    let df = fit_double_gaussian(
        win.u,
        win.yw,
        DoubleFitInit {
            b0: ev.fit.b0,
            b1: ev.fit.b1,
            sigma: sigma_exp,
        },
        &seeds,
        DoubleFitBounds {
            sigma: (0.88 * sigma_exp, 1.08 * sigma_exp),
            sep_sigma: (0.75, 2.20),
            min_abs_sep: 2.0,
        },
        win.mode,
    )?;

    let dc_con = sf_con.loss - df.loss;
    let dof2 = win.yw.len().saturating_sub(7).max(1) as f64;
    let rchi2 = df.loss / dof2;
    let a_min = df.amp1.min(df.amp2);
    let a_max = df.amp1.max(df.amp2);
    if dc_con < SUB_SPARROW_MIN_CONSTRAINED_DC
        || (rchi2 > 3.2 && df.loss > 0.78 * sf_con.loss)
        || df.loss > ev.fit.loss + 2.5
        || a_min < SUB_SPARROW_MIN_AMP_RATIO * a_max
    {
        return None;
    }

    let snr1 = compute_currie_snr(
        win.u, df.b0, df.b1, 0.0, df.amp1, df.mu1_u, df.sigma_u, win.mode,
    );
    let snr2 = compute_currie_snr(
        win.u, df.b0, df.b1, 0.0, df.amp2, df.mu2_u, df.sigma_u, win.mode,
    );
    if snr1 < SUB_SPARROW_MIN_SPLIT_SNR || snr2 < SUB_SPARROW_MIN_SPLIT_SNR {
        return None;
    }

    let mu1_x = df.mu1_u.mul_add(ev.dx_c, win.spectrum_x[ev.apex]);
    let mu2_x = df.mu2_u.mul_add(ev.dx_c, win.spectrum_x[ev.apex]);
    let n = win.spectrum_x.len();
    let c1 = searchsorted_left(win.spectrum_x, mu1_x).min(n - 1);
    let c2 = searchsorted_left(win.spectrum_x, mu2_x).min(n - 1);
    if c2 < c1 + 2 || mu1_x < win.spectrum_x[ev.lo] || mu2_x > win.spectrum_x[ev.hi] {
        return None;
    }

    if is_left_tailed_singlet(win, ev, &df, (0.85 * sigma_exp, 1.12 * sigma_exp)) {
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
    let a_min = mf.peaks.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let a_max = mf.peaks.iter().map(|p| p.1).fold(0.0_f64, f64::max);
    if a_min < RAYLEIGH_MIN_AMP_RATIO * a_max {
        return None;
    }

    let n = win.spectrum_x.len();
    let mut centroids_x = Vec::with_capacity(mf.peaks.len());
    let mut c_indices = Vec::with_capacity(mf.peaks.len());
    for &(mu_u, amp) in &mf.peaks {
        let snr = compute_currie_snr(win.u, mf.b0, mf.b1, 0.0, amp, mu_u, mf.sigma_u, win.mode);
        if snr < split_snr_min {
            return None;
        }
        let mu_x = mu_u.mul_add(ev.dx_c, win.spectrum_x[ev.apex]);
        if mu_x < win.spectrum_x[ev.lo] || mu_x > win.spectrum_x[ev.hi] {
            return None;
        }
        centroids_x.push(mu_x);
        c_indices.push(searchsorted_left(win.spectrum_x, mu_x).min(n - 1));
    }

    // Require a physical saddle dip between every adjacent pair of centroids.
    for k in 0..(c_indices.len() - 1) {
        let c1 = c_indices[k];
        let c2 = c_indices[k + 1];
        if c2 <= c1 + 1 {
            return None;
        }
        let y_val = win.y_sm3[c1 + 1..c2]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let y_minor = win.y_sm3[c1].min(win.y_sm3[c2]);
        let base_mid = mf
            .b1
            .mul_add(0.5 * (mf.peaks[k].0 + mf.peaks[k + 1].0), mf.b0);
        let prom_minor = (y_minor - base_mid).max(1.0);
        let dip_req = (3.0 * y_val.abs().max(1.0).sqrt()).max(0.18 * prom_minor);
        if y_minor - y_val < dip_req {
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

    #[test]
    fn left_tail_guard_preserves_czt_tailed_singlet_and_splits_true_left_doublet() {
        let n = 160usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let sigma = 4.0_f64;

        // 1. CZT-like left-tailed singlet at ch 90 (Gaussian + strong low-energy EMG tail).
        let y_tailed: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 90.0) / sigma;
                let g = 1_200.0 * (-0.5 * z * z).exp();
                let tail = 550.0 * left_emg_tail(z, 0.70);
                (30.0 + g + tail).round()
            })
            .collect();
        let y_sm3_t = smooth_binomial(&y_tailed, 1);
        let lo = 55usize;
        let apex = 90usize;
        let hi = 115usize;
        let u: Vec<f64> = x[lo..=hi].iter().map(|&xi| xi - x[apex]).collect();
        let yw_t = &y_tailed[lo..=hi];
        let (_, _, c0_t) = fit_null_continuum(&u, yw_t, LossMode::PoissonCash);
        let sf_t = fit_single_gaussian(&u, yw_t, sigma, (0.50, 20.0), LossMode::PoissonCash);
        let ev_t = EvaluatedCandidate {
            lo,
            clipped_l: false,
            apex,
            hi,
            dx_c: 1.0,
            fit: sf_t,
            c0: c0_t,
            dc: (c0_t - sf_t.loss).max(0.0),
            snr_currie: compute_currie_snr(
                &u,
                sf_t.b0,
                sf_t.b1,
                0.0,
                sf_t.amp,
                sf_t.mu_u,
                sf_t.sigma_u,
                LossMode::PoissonCash,
            ),
            mu_x: x[apex] + sf_t.mu_u,
            sig_x: sf_t.sigma_u,
            sigma_pred: Some(sigma),
        };
        let win_t = DoubletWindow {
            spectrum_x: &x,
            y_sm3: &y_sm3_t,
            u: &u,
            yw: yw_t,
            mode: LossMode::PoissonCash,
        };
        assert!(
            try_sub_sparrow_blend_split(win_t, &ev_t, sigma).is_none(),
            "CZT left-tailed singlet must not be falsely split by sub-Sparrow"
        );
        assert!(
            try_rayleigh_doublet_rescue(win_t, &ev_t, Some(sigma), 4.2).is_none(),
            "CZT left-tailed singlet must not be falsely split by Rayleigh rescue"
        );

        // 2. Genuine left-flank doublet: minor peak (32% amp) at ch 75 + main peak at ch 90 (sep = 3.75σ).
        let y_dbl: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let p1 = 380.0 * (-0.5 * ((xi - 75.0) / sigma).powi(2)).exp();
                let p2 = 1_200.0 * (-0.5 * ((xi - 90.0) / sigma).powi(2)).exp();
                (30.0 + p1 + p2).round()
            })
            .collect();
        let y_sm3_d = smooth_binomial(&y_dbl, 1);
        let yw_d = &y_dbl[lo..=hi];
        let (_, _, c0_d) = fit_null_continuum(&u, yw_d, LossMode::PoissonCash);
        let sf_d = fit_single_gaussian(&u, yw_d, sigma, (0.50, 20.0), LossMode::PoissonCash);
        let ev_d = EvaluatedCandidate {
            lo,
            clipped_l: false,
            apex,
            hi,
            dx_c: 1.0,
            fit: sf_d,
            c0: c0_d,
            dc: (c0_d - sf_d.loss).max(0.0),
            snr_currie: compute_currie_snr(
                &u,
                sf_d.b0,
                sf_d.b1,
                0.0,
                sf_d.amp,
                sf_d.mu_u,
                sf_d.sigma_u,
                LossMode::PoissonCash,
            ),
            mu_x: x[apex] + sf_d.mu_u,
            sig_x: sf_d.sigma_u,
            sigma_pred: Some(sigma),
        };
        let win_d = DoubletWindow {
            spectrum_x: &x,
            y_sm3: &y_sm3_d,
            u: &u,
            yw: yw_d,
            mode: LossMode::PoissonCash,
        };
        let split = try_rayleigh_doublet_rescue(win_d, &ev_d, Some(sigma), 4.2);
        assert!(
            split.is_some(),
            "genuine 32%-amplitude left-flank doublet must still split under Rayleigh rescue"
        );
    }

    #[test]
    fn rayleigh_multiplet_rescue_resolves_synthetic_triplet() {
        let n = 160usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let sigma = 3.0_f64;
        // Three peaks inside one broad ROI at ch 62, 74, 86 (sep = 4.0σ each).
        let y: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let p1 = 700.0 * (-0.5 * ((xi - 62.0) / sigma).powi(2)).exp();
                let p2 = 1_100.0 * (-0.5 * ((xi - 74.0) / sigma).powi(2)).exp();
                let p3 = 600.0 * (-0.5 * ((xi - 86.0) / sigma).powi(2)).exp();
                (25.0 + p1 + p2 + p3).round()
            })
            .collect();
        let y_sm3 = smooth_binomial(&y, 1);
        let lo = 45usize;
        let apex = 74usize;
        let hi = 105usize;
        let u: Vec<f64> = x[lo..=hi].iter().map(|&xi| xi - x[apex]).collect();
        let yw = &y[lo..=hi];
        let (_, _, c0) = fit_null_continuum(&u, yw, LossMode::PoissonCash);
        let sf = fit_single_gaussian(&u, yw, sigma, (0.50, 20.0), LossMode::PoissonCash);
        let ev = EvaluatedCandidate {
            lo,
            clipped_l: false,
            apex,
            hi,
            dx_c: 1.0,
            fit: sf,
            c0,
            dc: (c0 - sf.loss).max(0.0),
            snr_currie: compute_currie_snr(
                &u,
                sf.b0,
                sf.b1,
                0.0,
                sf.amp,
                sf.mu_u,
                sf.sigma_u,
                LossMode::PoissonCash,
            ),
            mu_x: x[apex] + sf.mu_u,
            sig_x: sf.sigma_u,
            sigma_pred: Some(sigma),
        };
        let win = DoubletWindow {
            spectrum_x: &x,
            y_sm3: &y_sm3,
            u: &u,
            yw,
            mode: LossMode::PoissonCash,
        };

        let rescue = try_rayleigh_multiplet_rescue(win, &ev, Some(sigma), 0.0, 4.2)
            .expect("triplet cluster must be rescued");
        assert_eq!(
            rescue.centroids_x.len(),
            3,
            "expected 3 resolved triplet centroids, got {:?}",
            rescue.centroids_x
        );
        for (&got, &want) in rescue.centroids_x.iter().zip([62.0_f64, 74.0, 86.0].iter()) {
            assert!(
                (got - want).abs() < 0.8,
                "triplet centroid mismatch: got {got:.2}, expected {want:.1}"
            );
        }
    }
}
