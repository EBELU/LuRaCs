//! Two-stage blind detector-resolution self-calibration:
//!
//! 1. **Stage 1 (`fit_resolution_profile`)**: coarse quadrature/square-root width
//!    profile fitted via asymmetric Huber IRLS from Pass-1 multi-scale matched-filter
//!    anchors (supporting `>= 3`, `2`, `1`, and `0` anchors).
//! 2. **Stage 2 (`PhysicalResolution` / `ResolutionModel`)**: refined 3-term
//!    quadrature Fano/scintillation resolution model
//!    `σ²(t) = dx_med² * (a0 + a1*t + a2*t²)` fitted via Theil–Sen initialization
//!    and asymmetric redescending Cauchy IRLS from clean Pass-1 Gaussian singlets,
//!    used for look-elsewhere `N_eff`, extrapolation-aware width corridors, regime
//!    gating, and public reporting via [`SelfCalibratedResolution`].

use super::cash_solver::solve_linear;
use super::discriminator::EvaluatedCandidate;
use super::signal_utils::FWHM_PER_SIGMA;
use crate::helpers::median;

/// Minimum mid-spectrum relative resolution `σ_x / (x_mid − x_0)` for sub-Sparrow splitting
/// (scintillator regime). `HPGe` ≈ 0.07–0.1%, `CsI`/`NaI` ≈ 1.5–3%.
const SUB_SPARROW_MIN_RELATIVE_RESOLUTION: f64 = 0.005;

// Stage-1 asymmetric Huber IRLS relative-residual thresholds.
const HUBER_POS_THRESH: f64 = 0.15;
const HUBER_NEG_THRESH: f64 = 0.25;

// Stage-2 clean singlet anchor selection & Cauchy IRLS thresholds.
const ANCHOR_MIN_DC: f64 = 80.0;
const ANCHOR_MAX_SE_SIGMA_REL: f64 = 0.16;
const ANCHOR_MAX_REDUCED_LOSS: f64 = 4.0;
const CAUCHY_POS_THRESH: f64 = 0.07;
const CAUCHY_NEG_THRESH: f64 = 0.18;

// 2-anchor doublet-contamination guard ratio.
const TWO_ANCHOR_MAX_OUTLIER_RATIO: f64 = 1.60;

// Extrapolation corridor widening cap and slope outside `[anchor_t_min, anchor_t_max]`.
const EXTRAP_MARGIN_SLOPE: f64 = 0.80;
const EXTRAP_MARGIN_MAX: f64 = 0.35;

/// Classification of how the blind detector-resolution curve was calibrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionModelKind {
    /// Full quadrature Fano/scintillation curve fitted across `>= 3` clean anchors.
    Calibrated,
    /// Two-parameter quadrature Fano curve fitted across `2` well-separated clean anchors.
    TwoAnchor,
    /// Single-anchor Fano-like extrapolation from `1` clean anchor.
    SingleAnchor,
    /// Dimensionless channel-count prior when zero clean anchors were available.
    Prior,
}

/// Public summary of the blind detector-resolution curve inferred during peak detection.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SelfCalibratedResolution {
    /// Calibration regime actually achieved for this spectrum.
    kind: ResolutionModelKind,
    /// Origin coordinate `x_0 = spectrum_x[i_lld]` used for normalized position `t`
    /// (affine-invariant and guaranteed at physical `E >= 0` even when `x[0] < 0`).
    x0: f64,
    /// Total spectral span `|x_max - x_0|`.
    x_span: f64,
    /// Median channel spacing `dx_med`.
    dx_med: f64,
    /// Quadrature variance coefficients `(a0, a1, a2)` in `dx_med²` units:
    /// `σ_x(t) = dx_med * sqrt(a0 + a1*t + a2*t²)` (populated for `Calibrated` / `TwoAnchor`).
    a0: f64,
    a1: f64,
    a2: f64,
    /// Single-anchor reference `(e_ref, sig_x_ref)` (populated for `SingleAnchor`).
    single_anchor_ref: Option<(f64, f64)>,
    /// Prior baseline `σ_ch` (populated for `Prior`).
    prior_base_sig_ch: Option<f64>,
    /// Number of clean singlet anchors used to build the model.
    anchor_count: usize,
    /// Normalized `[min_t, max_t]` span of the anchors (when `>= 1` anchor existed).
    anchor_t_range: Option<(f64, f64)>,
    /// Effective number of independent Gaussian resolution elements above the LLD.
    n_eff: f64,
}

impl SelfCalibratedResolution {
    /// Returns the calibration regime actually achieved for this spectrum.
    #[must_use]
    pub const fn kind(&self) -> ResolutionModelKind {
        self.kind
    }

    /// Returns the origin coordinate `x_0 = spectrum_x[i_lld]` used for normalized position `t`.
    #[must_use]
    pub const fn x0(&self) -> f64 {
        self.x0
    }

    /// Returns the total spectral span `|x_max - x_0|`.
    #[must_use]
    pub const fn x_span(&self) -> f64 {
        self.x_span
    }

    /// Returns the median channel spacing `dx_med`.
    #[must_use]
    pub const fn dx_med(&self) -> f64 {
        self.dx_med
    }

    /// Returns quadrature variance coefficients `(a0, a1, a2)` in `dx_med²` units when calibrated.
    ///
    /// Returns `Some` for [`ResolutionModelKind::Calibrated`] and
    /// [`ResolutionModelKind::TwoAnchor`], or `None` for single-anchor / prior regimes.
    #[must_use]
    pub const fn quadrature_coeffs(&self) -> Option<(f64, f64, f64)> {
        match self.kind {
            ResolutionModelKind::Calibrated | ResolutionModelKind::TwoAnchor => {
                Some((self.a0, self.a1, self.a2))
            }
            ResolutionModelKind::SingleAnchor | ResolutionModelKind::Prior => None,
        }
    }

    /// Returns the single-anchor reference `(e_ref, sig_x_ref)` when `kind() == SingleAnchor`.
    #[must_use]
    pub const fn single_anchor_ref(&self) -> Option<(f64, f64)> {
        self.single_anchor_ref
    }

    /// Returns the prior baseline `σ_ch` when `kind() == Prior`.
    #[must_use]
    pub const fn prior_base_sig_ch(&self) -> Option<f64> {
        self.prior_base_sig_ch
    }

    /// Returns the number of clean singlet anchors used to build the model.
    #[must_use]
    pub const fn anchor_count(&self) -> usize {
        self.anchor_count
    }

    /// Returns the normalized `[min_t, max_t]` span of the anchors when at least one existed.
    #[must_use]
    pub const fn anchor_t_range(&self) -> Option<(f64, f64)> {
        self.anchor_t_range
    }

    /// Returns the effective number of independent Gaussian resolution elements above the LLD.
    #[must_use]
    pub const fn n_eff(&self) -> f64 {
        self.n_eff
    }

    /// Predicts Gaussian peak width `σ_x` in `spectrum_x` units at coordinate `x`.
    #[must_use]
    pub fn predict_sigma_x(&self, x: f64) -> f64 {
        if !x.is_finite() {
            return f64::NAN;
        }
        match self.kind {
            ResolutionModelKind::Calibrated | ResolutionModelKind::TwoAnchor => {
                let t = ((x - self.x0).max(0.0) / self.x_span.max(1e-12)).clamp(0.0, 1.0);
                let v_norm = self
                    .a2
                    .mul_add(t * t, self.a1.mul_add(t, self.a0))
                    .max(1e-12);
                v_norm.sqrt() * self.dx_med
            }
            ResolutionModelKind::SingleAnchor => {
                let (e_ref, sig_x_ref) = self.single_anchor_ref.unwrap_or((1.0, self.dx_med));
                single_anchor_sigma_x(x, self.x0, self.dx_med, e_ref, sig_x_ref)
            }
            ResolutionModelKind::Prior => {
                let base = self.prior_base_sig_ch.unwrap_or(5.5);
                let ch = ((x - self.x0).max(0.0) / self.dx_med.max(1e-12)).round() as usize;
                prior_sigma_ch(ch, base) * self.dx_med
            }
        }
    }

    /// Predicts Gaussian FWHM in `spectrum_x` units at coordinate `x`.
    #[must_use]
    pub fn predict_fwhm_x(&self, x: f64) -> f64 {
        FWHM_PER_SIGMA * self.predict_sigma_x(x)
    }

    /// Predicts Gaussian peak width `σ_ch` in local channel units at coordinate `x` with spacing `dx`.
    #[must_use]
    pub fn predict_sigma_ch(&self, x: f64, dx: f64) -> f64 {
        if !x.is_finite() || !dx.is_finite() || dx <= 0.0 {
            return f64::NAN;
        }
        (self.predict_sigma_x(x) / dx.max(1e-12)).max(0.5)
    }
}

/// Default channel-count prior baseline width (`σ_ch`) when zero strong anchors exist.
#[inline]
const fn prior_base_sigma_ch(n: usize) -> f64 {
    if n >= 4000 { 1.8 } else { 5.5 }
}

/// Evaluate the dimensionless channel-count prior `σ_ch(i)` at channel `i`.
#[inline]
fn prior_sigma_ch(i: usize, base_sig_ch: f64) -> f64 {
    (base_sig_ch * (i.max(30) as f64 / 200.0).sqrt()).clamp(0.80, 24.0)
}

/// Fano-like single-anchor extrapolation in `x`-units when only `1` anchor exists.
#[inline]
fn single_anchor_sigma_x(x_i: f64, x0: f64, dx_med: f64, e_ref: f64, sig_x_ref: f64) -> f64 {
    let e_eff = (x_i - x0).max(20.0 * dx_med);
    sig_x_ref * 0.65_f64.mul_add((e_eff / e_ref).sqrt(), 0.35)
}

// ---------------------------------------------------------------------------
// Stage 1: Coarse blind resolution profile from multi-scale filter anchors
// ---------------------------------------------------------------------------

/// Fit a coarse per-channel width prediction `σ_pred[i]` (in channels) from
/// Pass-1 matched-filter anchors `(idx, x_i, s_x, s_ch)`.
pub(super) fn fit_resolution_profile(
    x: &[f64],
    dx: &[f64],
    first_nz: usize,
    anchors: &[(usize, f64, f64, f64)],
) -> Vec<f64> {
    let n = x.len();
    let dx_med = median(dx).max(1e-12);
    let x0 = x[first_nz.min(n - 1)];
    let x_span = (x[n - 1] - x0).abs().max(1e-12);

    if anchors.len() >= 3 {
        let mut ax: Vec<f64> = anchors.iter().map(|a| (a.1 - x0).max(0.0)).collect();
        let mut asx: Vec<f64> = anchors.iter().map(|a| a.2).collect();

        let ratios: Vec<f64> = ax
            .iter()
            .zip(asx.iter())
            .map(|(&xi, &sxi)| sxi / xi.max(10.0 * dx_med).sqrt())
            .collect();
        let med_r = median(&ratios);
        let filtered: Vec<(f64, f64)> = ax
            .iter()
            .copied()
            .zip(asx.iter().copied())
            .zip(ratios.iter().copied())
            .filter(|&(_, r)| r >= 0.35 * med_r && r <= 2.2 * med_r)
            .map(|(pair, _)| pair)
            .collect();
        if filtered.len() >= 2 {
            ax = filtered.iter().map(|p| p.0).collect();
            asx = filtered.iter().map(|p| p.1).collect();
        }

        let sqx: Vec<f64> = ax.iter().map(|&v| v.sqrt()).collect();
        let min_sx = asx.iter().copied().fold(f64::INFINITY, f64::min);
        let mut w_ir = vec![1.0_f64; ax.len()];
        let mut c0 = min_sx;
        let mut c1 = 0.0_f64;

        for _ in 0..10 {
            let sw: f64 = w_ir.iter().sum::<f64>().max(1e-12);
            let sx_mean = w_ir
                .iter()
                .zip(sqx.iter())
                .map(|(&w, &q)| w * q)
                .sum::<f64>()
                / sw;
            let sy_mean = w_ir
                .iter()
                .zip(asx.iter())
                .map(|(&w, &y)| w * y)
                .sum::<f64>()
                / sw;
            let mut num = 0.0_f64;
            let mut den = 0.0_f64;
            for ((&w, &q), &yv) in w_ir.iter().zip(sqx.iter()).zip(asx.iter()) {
                let dq = q - sx_mean;
                num = (w * dq).mul_add(yv - sy_mean, num);
                den = (w * dq).mul_add(dq, den);
            }
            c1 = if den > 1e-12 {
                (num / den).max(0.0)
            } else {
                0.0
            };
            c0 = c1.mul_add(-sx_mean, sy_mean).max(0.05 * min_sx);

            for ((wi, &q), &yv) in w_ir.iter_mut().zip(sqx.iter()).zip(asx.iter()) {
                let pred = c1.mul_add(q, c0).max(1e-9);
                let rel = (yv - pred) / pred;
                // Asymmetric Huber: penalize positive doublet outliers tighter than negative
                *wi = if rel > HUBER_POS_THRESH {
                    HUBER_POS_THRESH / rel
                } else if rel < -HUBER_NEG_THRESH {
                    -HUBER_NEG_THRESH / rel
                } else {
                    1.0
                };
            }
        }

        return x
            .iter()
            .zip(dx.iter())
            .map(|(&xi, &dxi)| {
                let sig_x = c1.mul_add((xi - x0).max(0.0).sqrt(), c0);
                (sig_x / dxi).clamp(0.70, 28.0)
            })
            .collect();
    }

    // 2-anchor coarse quadrature fit when both anchors are well separated and mutually consistent.
    if anchors.len() == 2 {
        let mut pair = [
            (
                ((anchors[0].1 - x0).max(0.0) / x_span).clamp(0.0, 1.0),
                anchors[0].2,
            ),
            (
                ((anchors[1].1 - x0).max(0.0) / x_span).clamp(0.0, 1.0),
                anchors[1].2,
            ),
        ];
        if pair[0].0 > pair[1].0 {
            pair.swap(0, 1);
        }
        let (t0, sx0) = pair[0];
        let (t1, sx1) = pair[1];
        if t1 - t0 >= 0.08 {
            let v0 = sx0 * sx0;
            let v1 = sx1 * sx1;
            let a1 = ((v1 - v0) / (t1 - t0)).max(0.0);
            let a0 = a1.mul_add(-t0, v0).max(0.15 * v0.min(v1));
            // Check doublet guard against single-anchor prediction from narrower anchor.
            let (narrow_t, narrow_sx, other_t, other_sx) = if sx0 <= sx1 {
                (t0, sx0, t1, sx1)
            } else {
                (t1, sx1, t0, sx0)
            };
            let e_ref = (narrow_t * x_span).max(20.0 * dx_med);
            let pred_other =
                single_anchor_sigma_x(other_t.mul_add(x_span, x0), x0, dx_med, e_ref, narrow_sx);
            if other_sx <= TWO_ANCHOR_MAX_OUTLIER_RATIO * pred_other {
                return x
                    .iter()
                    .zip(dx.iter())
                    .map(|(&xi, &dxi)| {
                        let t = ((xi - x0).max(0.0) / x_span).clamp(0.0, 1.0);
                        let sig_x = a1.mul_add(t, a0).max(1e-12).sqrt();
                        (sig_x / dxi).clamp(0.70, 28.0)
                    })
                    .collect();
            }
        }
    }

    if let Some(&(_, x_a, sx_a, _)) = anchors.first() {
        let e_ref = (x_a - x0).max(20.0 * dx_med);
        return x
            .iter()
            .zip(dx.iter())
            .map(|(&xi, &dxi)| {
                let sig_x = single_anchor_sigma_x(xi, x0, dx_med, e_ref, sx_a);
                (sig_x / dxi).clamp(0.70, 28.0)
            })
            .collect();
    }

    let base = prior_base_sigma_ch(n);
    (0..n).map(|i| prior_sigma_ch(i, base)).collect()
}

// ---------------------------------------------------------------------------
// Stage 2: Refined physical quadrature Fano/scintillation resolution model
// ---------------------------------------------------------------------------

pub(super) struct PhysicalResolution {
    x0: f64,
    x_span: f64,
    dx_med: f64,
    /// Quadrature variance coefficients in `dx_med²` units: `σ_x² / dx_med² = a0 + a1*t + a2*t²`.
    a0: f64,
    a1: f64,
    a2: f64,
    anchor_count: usize,
    anchor_t_min: f64,
    anchor_t_max: f64,
    is_two_anchor: bool,
}

impl PhysicalResolution {
    /// Non-negative weighted least squares on the quadrature basis `[1, t, t²]`
    /// with `a0 >= floor_a0`, `a1 >= 0`, and `a2 >= 0`.
    fn fit_nnls_3(t: &[f64], v: &[f64], w: &[f64], allow_quad_t: bool) -> (f64, f64, f64) {
        let min_v = v.iter().copied().fold(f64::INFINITY, f64::min);
        let floor_a0 = (0.0225 * min_v).max(1e-9);
        let sw = w.iter().sum::<f64>().max(1e-12);
        let v_mean = w
            .iter()
            .zip(v.iter())
            .map(|(&wi, &vi)| wi * vi)
            .sum::<f64>()
            / sw;
        let mut best = (v_mean.max(floor_a0), 0.0_f64, 0.0_f64);
        let mut best_rss = w
            .iter()
            .zip(v.iter())
            .map(|(&wi, &vi)| wi * (vi - best.0).powi(2))
            .sum::<f64>();

        // Candidate 1: physical Fano/scintillation quadrature law `a0 + a1 * t`
        // with `a0 >= floor_a0`, `a1 >= 0`.
        {
            let tm = w
                .iter()
                .zip(t.iter())
                .map(|(&wi, &ti)| wi * ti)
                .sum::<f64>()
                / sw;
            let mut num = 0.0_f64;
            let mut den = 0.0_f64;
            for ((&wi, &ti), &vi) in w.iter().zip(t.iter()).zip(v.iter()) {
                let dt = ti - tm;
                num = (wi * dt).mul_add(vi - v_mean, num);
                den = (wi * dt).mul_add(dt, den);
            }
            if den > 1e-12 {
                let a1 = (num / den).max(0.0);
                let a0 = a1.mul_add(-tm, v_mean).max(floor_a0);
                // Re-project `a1` if `a0` hit the non-negativity floor.
                let a1_proj = if a0 <= floor_a0 + 1e-12 {
                    let mut n2 = 0.0_f64;
                    let mut d2 = 0.0_f64;
                    for ((&wi, &ti), &vi) in w.iter().zip(t.iter()).zip(v.iter()) {
                        n2 = (wi * ti).mul_add(vi - a0, n2);
                        d2 = (wi * ti).mul_add(ti, d2);
                    }
                    if d2 > 1e-12 { (n2 / d2).max(0.0) } else { a1 }
                } else {
                    a1
                };
                let rss: f64 = w
                    .iter()
                    .zip(t.iter())
                    .zip(v.iter())
                    .map(|((&wi, &ti), &vi)| wi * (vi - a1_proj.mul_add(ti, a0)).powi(2))
                    .sum();
                if rss < best_rss {
                    best_rss = rss;
                    best = (a0, a1_proj, 0.0);
                }
            }
        }

        if allow_quad_t {
            let t2: Vec<f64> = t.iter().map(|&ti| ti * ti).collect();

            // Candidate 2: `a0 + a2 * t²` with `a0 >= floor_a0`, `a2 >= 0`.
            let t2m = w.iter().zip(t2.iter()).map(|(&wi, &q)| wi * q).sum::<f64>() / sw;
            let mut num = 0.0_f64;
            let mut den = 0.0_f64;
            for ((&wi, &q), &vi) in w.iter().zip(t2.iter()).zip(v.iter()) {
                let dq = q - t2m;
                num = (wi * dq).mul_add(vi - v_mean, num);
                den = (wi * dq).mul_add(dq, den);
            }
            if den > 1e-12 {
                let a2 = (num / den).max(0.0);
                let a0 = a2.mul_add(-t2m, v_mean).max(floor_a0);
                let rss: f64 = w
                    .iter()
                    .zip(t2.iter())
                    .zip(v.iter())
                    .map(|((&wi, &q), &vi)| wi * (vi - a2.mul_add(q, a0)).powi(2))
                    .sum();
                if rss < best_rss {
                    best_rss = rss;
                    best = (a0, 0.0, a2);
                }
            }

            // Candidate 3: full 3-term `a0 + a1 * t + a2 * t²` with `a0 >= floor_a0, a1 >= 0, a2 >= 0`.
            let mut m = [[0.0_f64; 3]; 3];
            let mut rhs = [0.0_f64; 3];
            for idx in 0..t.len() {
                let wi = w[idx];
                let phi = [1.0, t[idx], t2[idx]];
                for r in 0..3 {
                    rhs[r] = (wi * v[idx]).mul_add(phi[r], rhs[r]);
                    for c in 0..3 {
                        m[r][c] = (wi * phi[r]).mul_add(phi[c], m[r][c]);
                    }
                }
            }
            m[1][1] += 1e-9;
            m[2][2] += 1e-9;
            if let Some([a0, a1, a2]) = solve_linear(m, rhs)
                && a0 >= floor_a0
                && a1 >= 0.0
                && a2 >= 0.0
            {
                let rss: f64 = w
                    .iter()
                    .zip(t.iter())
                    .zip(t2.iter())
                    .zip(v.iter())
                    .map(|(((&wi, &ti), &q), &vi)| {
                        let pred = a2.mul_add(q, a1.mul_add(ti, a0));
                        wi * (vi - pred).powi(2)
                    })
                    .sum();
                if rss < best_rss {
                    best = (a0, a1, a2);
                }
            }
        }
        best
    }

    fn collect_clean_anchors(
        evals: &[EvaluatedCandidate],
        x0: f64,
        x_span: f64,
        dx_med: f64,
        i_lld: usize,
        max_sig_ch: f64,
    ) -> Vec<&EvaluatedCandidate> {
        let mut raw_anchors: Vec<&EvaluatedCandidate> = evals
            .iter()
            .filter(|e| {
                let dof = e.hi.saturating_sub(e.lo).saturating_sub(4).max(1) as f64;
                let t_e = ((e.mu_x - x0).max(0.0) / x_span).clamp(0.0, 1.0);
                let rel_fwhm_ok =
                    t_e < 0.12 || (FWHM_PER_SIGMA * e.sig_x) <= 0.35 * (e.mu_x - x0).max(dx_med);
                e.dc >= ANCHOR_MIN_DC
                    && e.fit.se_sigma_rel <= ANCHOR_MAX_SE_SIGMA_REL
                    && (e.fit.loss / dof) <= ANCHOR_MAX_REDUCED_LOSS
                    && e.fit.sigma_u <= 0.70 * max_sig_ch
                    && rel_fwhm_ok
                    && e.apex > i_lld + (3.5 * e.fit.sigma_u).ceil() as usize
            })
            .collect();

        raw_anchors.sort_by_key(|a| a.apex);
        let mut anchors: Vec<&EvaluatedCandidate> = Vec::with_capacity(raw_anchors.len());
        for cand in raw_anchors {
            if let Some(last) = anchors.last_mut()
                && cand.apex.abs_diff(last.apex) <= 3
            {
                if cand.fit.se_sigma_rel < last.fit.se_sigma_rel {
                    *last = cand;
                }
                continue;
            }
            anchors.push(cand);
        }
        anchors
    }

    /// Fit a 2-parameter quadrature Fano curve `a0 + a1 * t` when exactly 2 well-separated
    /// clean anchors exist, guarding against 1-singlet + 1-doublet contamination.
    fn fit_from_two_anchors(
        anchors: &[&EvaluatedCandidate],
        x0: f64,
        x_span: f64,
        dx_med: f64,
    ) -> Option<Self> {
        if anchors.len() != 2 {
            return None;
        }
        let mut pair = [anchors[0], anchors[1]];
        let t_of = |a: &EvaluatedCandidate| ((a.mu_x - x0).max(0.0) / x_span).clamp(0.0, 1.0);
        if t_of(pair[0]) > t_of(pair[1]) {
            pair.swap(0, 1);
        }
        let t0 = t_of(pair[0]);
        let t1 = t_of(pair[1]);
        if t1 - t0 < 0.08 {
            return None;
        }

        // Guard against one anchor being a broadened doublet: check mutual consistency
        // against single-anchor Fano scaling from the narrower anchor.
        let (narrow, other) = if pair[0].sig_x <= pair[1].sig_x {
            pair.into()
        } else {
            (pair[1], pair[0])
        };
        let e_ref = (narrow.mu_x - x0).max(20.0 * dx_med);
        let pred_other = single_anchor_sigma_x(other.mu_x, x0, dx_med, e_ref, narrow.sig_x);
        if other.sig_x > TWO_ANCHOR_MAX_OUTLIER_RATIO * pred_other {
            return None;
        }

        let y0 = (pair[0].sig_x / dx_med).max(1e-9);
        let y1 = (pair[1].sig_x / dx_med).max(1e-9);
        let v0 = y0 * y0;
        let v1 = y1 * y1;
        let floor_a0 = (0.04 * v0.min(v1)).max(1e-9);
        let a1 = ((v1 - v0) / (t1 - t0)).max(0.0);
        let a0 = a1.mul_add(-t0, v0).max(floor_a0);
        let a1_proj = if a0 <= floor_a0 + 1e-12 && t1 > 1e-9 {
            ((v1 - a0) / t1).max(0.0)
        } else {
            a1
        };

        Some(Self {
            x0,
            x_span,
            dx_med,
            a0,
            a1: a1_proj,
            a2: 0.0,
            anchor_count: 2,
            anchor_t_min: t0,
            anchor_t_max: t1,
            is_two_anchor: true,
        })
    }

    fn fit_from_clean_anchors(
        anchors: &[&EvaluatedCandidate],
        x0: f64,
        x_span: f64,
        dx_med: f64,
    ) -> Option<Self> {
        if anchors.len() < 3 {
            return None;
        }

        let t: Vec<f64> = anchors
            .iter()
            .map(|a| ((a.mu_x - x0).max(0.0) / x_span).clamp(0.0, 1.0))
            .collect();
        let min_t = t.iter().copied().fold(f64::INFINITY, f64::min);
        let max_t = t.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if max_t - min_t < 0.08 {
            return None;
        }

        let y: Vec<f64> = anchors
            .iter()
            .map(|a| (a.sig_x / dx_med).max(1e-9))
            .collect();
        let v: Vec<f64> = y.iter().map(|&yi| yi * yi).collect();
        let min_v = v.iter().copied().fold(f64::INFINITY, f64::min);
        let wt_base: Vec<f64> = anchors
            .iter()
            .map(|a| 1.0 / a.fit.se_sigma_rel.powi(2).max(0.005))
            .collect();

        // Breakdown-proof pairwise Theil-Sen initialization in `(t, v = σ²)` so broadened
        // doublets among small anchor sets cannot pull the initial curve onto themselves.
        let mut slopes: Vec<f64> = Vec::new();
        for i in 0..anchors.len() {
            for j in (i + 1)..anchors.len() {
                let dt = t[j] - t[i];
                if dt >= 0.04 {
                    slopes.push(((v[j] - v[i]) / dt).max(0.0));
                }
            }
        }
        slopes.sort_by(f64::total_cmp);
        let a1_init = if slopes.is_empty() {
            0.0
        } else {
            slopes[(slopes.len() * 2) / 5]
        };
        let mut intercepts: Vec<f64> = t
            .iter()
            .zip(v.iter())
            .map(|(&ti, &vi)| a1_init.mul_add(-ti, vi))
            .collect();
        intercepts.sort_by(f64::total_cmp);
        let a0_init = intercepts[intercepts.len() / 3].max((0.0225 * min_v).max(1e-9));

        let mut coeffs = (a0_init, a1_init, 0.0_f64);
        let mut wt = vec![0.0_f64; anchors.len()];
        let allow_quad = anchors.len() >= 10;

        // Asymmetric redescending Cauchy IRLS in variance space:
        // weight by `1 / (4 * v_pred)` so variance residuals optimize relative `σ` error.
        for iter in 0..15 {
            for (((wi, &wb), &ti), &yi) in wt
                .iter_mut()
                .zip(wt_base.iter())
                .zip(t.iter())
                .zip(y.iter())
            {
                let v_pred = coeffs
                    .2
                    .mul_add(ti * ti, coeffs.1.mul_add(ti, coeffs.0))
                    .max(1e-12);
                let y_pred = v_pred.sqrt();
                let rel = (yi - y_pred) / y_pred;
                let w_rob = if rel > CAUCHY_POS_THRESH {
                    (CAUCHY_POS_THRESH / rel).powi(2)
                } else if rel < -CAUCHY_NEG_THRESH {
                    (CAUCHY_NEG_THRESH / (-rel)).powi(2)
                } else {
                    1.0
                };
                *wi = (wb * w_rob) / (4.0 * v_pred);
            }
            coeffs = Self::fit_nnls_3(&t, &v, &wt, allow_quad && iter >= 4);
        }

        Some(Self {
            x0,
            x_span,
            dx_med,
            a0: coeffs.0,
            a1: coeffs.1,
            a2: coeffs.2,
            anchor_count: anchors.len(),
            anchor_t_min: min_t,
            anchor_t_max: max_t,
            is_two_anchor: false,
        })
    }

    /// Dimensionless relative resolution `sigma_x(x_mid) / (x_mid - x_0)` at mid-spectrum.
    ///
    /// Unit- and offset-invariant: `HPGe` sits around `~0.1%`, `CsI`/`NaI`/`LaBr` around `~1-3%`.
    fn relative_resolution_mid(&self) -> f64 {
        let t_mid = 0.5_f64;
        let v_norm = self
            .a2
            .mul_add(t_mid * t_mid, self.a1.mul_add(t_mid, self.a0))
            .max(1e-12);
        (v_norm.sqrt() * self.dx_med) / (t_mid * self.x_span).max(1e-12)
    }

    /// Sub-Sparrow blend splitting is only physically justified in the broad scintillator
    /// regime. On `HPGe`, width excess comes from Doppler-broadened escape/annihilation peaks
    /// and resolvable pairs go through the Rayleigh doublet rescue instead.
    pub(super) fn allows_sub_sparrow_split(&self) -> bool {
        self.relative_resolution_mid() >= SUB_SPARROW_MIN_RELATIVE_RESOLUTION
    }

    /// Smoothly widening corridor margin `m >= 0` when extrapolating outside the anchor span
    /// `[anchor_t_min, anchor_t_max]`. Returns `0.0` inside the anchor span.
    #[inline]
    pub(super) fn extrapolation_margin(&self, mu_x: f64) -> f64 {
        let t = ((mu_x - self.x0).max(0.0) / self.x_span).clamp(0.0, 1.0);
        let dist = (self.anchor_t_min - t).max(t - self.anchor_t_max).max(0.0);
        (EXTRAP_MARGIN_SLOPE * dist).min(EXTRAP_MARGIN_MAX)
    }

    #[inline]
    pub(super) fn predict_sigma_ch(&self, mu_x: f64, dx_c: f64) -> f64 {
        let t = ((mu_x - self.x0).max(0.0) / self.x_span).clamp(0.0, 1.0);
        let v_norm = self
            .a2
            .mul_add(t * t, self.a1.mul_add(t, self.a0))
            .max(1e-12);
        (v_norm.sqrt() * self.dx_med) / dx_c.max(1e-12)
    }
}

/// Final channel-space detector resolution model used for look-elsewhere `N_eff`
/// calculation and width-corridor gating.
pub(super) enum ResolutionModel {
    /// Full quadrature Fano/scintillation curve fitted across `>= 3` (or `2`) clean anchors.
    Calibrated(PhysicalResolution),
    /// Single-anchor Fano-like extrapolation when only `1` strong anchor exists.
    SingleAnchor {
        x0: f64,
        x_span: f64,
        dx_med: f64,
        e_ref: f64,
        sig_x_ref: f64,
        max_sig_ch: f64,
        anchor_t: f64,
    },
    /// Dimensionless channel-count prior when zero strong anchors exist.
    Prior {
        x0: f64,
        x_span: f64,
        dx_med: f64,
        base_sig_ch: f64,
    },
}

impl ResolutionModel {
    pub(super) fn from_anchors(
        evals: &[EvaluatedCandidate],
        x0: f64,
        x_max: f64,
        dx_med: f64,
        i_lld: usize,
        n: usize,
        max_sig_ch: f64,
    ) -> Self {
        let x_span = (x_max - x0).abs().max(1e-12);
        let anchors =
            PhysicalResolution::collect_clean_anchors(evals, x0, x_span, dx_med, i_lld, max_sig_ch);
        if let Some(phys) = PhysicalResolution::fit_from_clean_anchors(&anchors, x0, x_span, dx_med)
        {
            return Self::Calibrated(phys);
        }
        if let Some(phys2) = PhysicalResolution::fit_from_two_anchors(&anchors, x0, x_span, dx_med)
        {
            return Self::Calibrated(phys2);
        }
        if let Some(best) = anchors
            .iter()
            .copied()
            .min_by(|a, b| a.fit.se_sigma_rel.total_cmp(&b.fit.se_sigma_rel))
        {
            let anchor_t = ((best.mu_x - x0).max(0.0) / x_span).clamp(0.0, 1.0);
            return Self::SingleAnchor {
                x0,
                x_span,
                dx_med,
                e_ref: (best.mu_x - x0).max(20.0 * dx_med),
                sig_x_ref: best.sig_x,
                max_sig_ch,
                anchor_t,
            };
        }
        Self::Prior {
            x0,
            x_span,
            dx_med,
            base_sig_ch: prior_base_sigma_ch(n),
        }
    }

    pub(super) const fn calibrated(&self) -> Option<&PhysicalResolution> {
        match self {
            Self::Calibrated(phys) => Some(phys),
            Self::SingleAnchor { .. } | Self::Prior { .. } => None,
        }
    }

    #[inline]
    fn sigma_ch_at(&self, i: usize, x_i: f64, dx_i: f64) -> f64 {
        match self {
            Self::Calibrated(phys) => phys.predict_sigma_ch(x_i, dx_i).max(0.5),
            Self::SingleAnchor {
                x0,
                dx_med,
                e_ref,
                sig_x_ref,
                max_sig_ch,
                ..
            } => {
                let sig_x = single_anchor_sigma_x(x_i, *x0, *dx_med, *e_ref, *sig_x_ref);
                (sig_x / dx_i.max(1e-12)).clamp(0.5, *max_sig_ch)
            }
            Self::Prior { base_sig_ch, .. } => prior_sigma_ch(i, *base_sig_ch),
        }
    }

    /// Effective number of independent Gaussian resolution elements above `i_lld`:
    /// `N_eff = max(1.0, sum_{i = i_lld}^{n - 1} 1 / (sqrt(2 * pi) * sigma_ch(i)))`.
    pub(super) fn effective_trials(&self, spectrum_x: &[f64], dx_all: &[f64], i_lld: usize) -> f64 {
        let n = spectrum_x.len().min(dx_all.len());
        if i_lld >= n {
            return 1.0;
        }
        let inv_sqrt_2pi = 1.0 / (2.0 * std::f64::consts::PI).sqrt();
        let mut sum = 0.0_f64;
        for (i, (&x_i, &dx_i)) in spectrum_x
            .iter()
            .zip(dx_all.iter())
            .enumerate()
            .take(n)
            .skip(i_lld)
        {
            sum += inv_sqrt_2pi / self.sigma_ch_at(i, x_i, dx_i);
        }
        sum.max(1.0)
    }

    /// Convert the internal model into the public [`SelfCalibratedResolution`] summary.
    pub(super) const fn to_public_summary(&self, n_eff: f64) -> SelfCalibratedResolution {
        match self {
            Self::Calibrated(phys) => SelfCalibratedResolution {
                kind: if phys.is_two_anchor {
                    ResolutionModelKind::TwoAnchor
                } else {
                    ResolutionModelKind::Calibrated
                },
                x0: phys.x0,
                x_span: phys.x_span,
                dx_med: phys.dx_med,
                a0: phys.a0,
                a1: phys.a1,
                a2: phys.a2,
                single_anchor_ref: None,
                prior_base_sig_ch: None,
                anchor_count: phys.anchor_count,
                anchor_t_range: Some((phys.anchor_t_min, phys.anchor_t_max)),
                n_eff,
            },
            Self::SingleAnchor {
                x0,
                x_span,
                dx_med,
                e_ref,
                sig_x_ref,
                anchor_t,
                ..
            } => SelfCalibratedResolution {
                kind: ResolutionModelKind::SingleAnchor,
                x0: *x0,
                x_span: *x_span,
                dx_med: *dx_med,
                a0: 0.0,
                a1: 0.0,
                a2: 0.0,
                single_anchor_ref: Some((*e_ref, *sig_x_ref)),
                prior_base_sig_ch: None,
                anchor_count: 1,
                anchor_t_range: Some((*anchor_t, *anchor_t)),
                n_eff,
            },
            Self::Prior {
                x0,
                x_span,
                dx_med,
                base_sig_ch,
            } => SelfCalibratedResolution {
                kind: ResolutionModelKind::Prior,
                x0: *x0,
                x_span: *x_span,
                dx_med: *dx_med,
                a0: 0.0,
                a1: 0.0,
                a2: 0.0,
                single_anchor_ref: None,
                prior_base_sig_ch: Some(*base_sig_ch),
                anchor_count: 0,
                anchor_t_range: None,
                n_eff,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peak_detection::cash_solver::SingleFit;

    fn make_eval(mu_x: f64, sig_ch: f64, dx: f64, dc: f64) -> EvaluatedCandidate {
        let apex = (mu_x / dx).round() as usize;
        EvaluatedCandidate {
            lo: apex.saturating_sub(15),
            clipped_l: false,
            apex,
            hi: apex + 15,
            dx_c: dx,
            fit: SingleFit {
                b0: 20.0,
                b1: 0.0,
                amp: 500.0,
                mu_u: 0.0,
                sigma_u: sig_ch,
                loss: 20.0,
                se_sigma_rel: 0.03,
            },
            c0: 20.0 + dc,
            dc,
            snr_currie: 25.0,
            mu_x,
            sig_x: sig_ch * dx,
            sigma_pred: None,
        }
    }

    #[test]
    fn fit_resolution_profile_resists_broadened_doublet_and_handles_fallbacks() {
        let n = 1024usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * 2.0).collect();
        let dx = vec![2.0; n];

        // True width law: sigma_x(x) = 3.0 + 0.55 * sqrt(x).
        let true_sig_ch = |xi: f64| 0.55_f64.mul_add(xi.sqrt(), 3.0) / 2.0;
        let mut anchors = vec![
            (100, 200.0, true_sig_ch(200.0) * 2.0, true_sig_ch(200.0)),
            (250, 500.0, true_sig_ch(500.0) * 2.0, true_sig_ch(500.0)),
            (500, 1000.0, true_sig_ch(1000.0) * 2.0, true_sig_ch(1000.0)),
            (750, 1500.0, true_sig_ch(1500.0) * 2.0, true_sig_ch(1500.0)),
            // Broadened doublet outlier (1.8x wider than true singlet law)
            (
                400,
                800.0,
                true_sig_ch(800.0) * 2.0 * 1.8,
                true_sig_ch(800.0) * 1.8,
            ),
        ];

        let pred = fit_resolution_profile(&x, &dx, 0, &anchors);
        let err_at_500 = (pred[500] - true_sig_ch(1000.0)).abs() / true_sig_ch(1000.0);
        assert!(
            err_at_500 < 0.08,
            "asymmetric Huber IRLS should resist broadened doublet outlier: pred={}, true={}",
            pred[500],
            true_sig_ch(1000.0)
        );

        // Two-anchor coarse quadrature fit
        let two_anchors = vec![anchors[0], anchors[2]];
        let pred_2 = fit_resolution_profile(&x, &dx, 0, &two_anchors);
        assert!((pred_2[100] - true_sig_ch(200.0)).abs() < 0.15);
        assert!((pred_2[500] - true_sig_ch(1000.0)).abs() < 0.15);

        // Single-anchor fallback should match anchor width at anchor position.
        anchors.truncate(1);
        let pred_1 = fit_resolution_profile(&x, &dx, 0, &anchors);
        assert!((pred_1[100] - true_sig_ch(200.0)).abs() < 1e-6);

        // Zero-anchor fallback should return finite, positive prior widths.
        let pred_0 = fit_resolution_profile(&x, &dx, 0, &[]);
        assert!(pred_0.iter().all(|&s| s.is_finite() && s >= 0.80));
    }

    #[test]
    fn physical_resolution_quadrature_resists_doublet_and_classifies_regimes() {
        // Scintillator regime (1024 ch, dx = 2.5 keV, quadrature law sigma_ch = sqrt(4 + 0.09*E))
        let true_sig_ch = |e: f64| 0.09_f64.mul_add(e, 4.0).sqrt();
        let evals_scint = vec![
            make_eval(250.0, true_sig_ch(250.0), 2.5, 400.0),
            make_eval(662.0, true_sig_ch(662.0), 2.5, 600.0),
            make_eval(1173.0, true_sig_ch(1173.0), 2.5, 500.0),
            make_eval(1461.0, true_sig_ch(1461.0), 2.5, 450.0),
            // Contaminated doublet (1.6x wider)
            make_eval(900.0, true_sig_ch(900.0) * 1.6, 2.5, 500.0),
        ];
        let model_scint =
            ResolutionModel::from_anchors(&evals_scint, 0.0, 2560.0, 2.5, 0, 1024, 30.0);
        let phys_scint = model_scint
            .calibrated()
            .expect("scintillator model should calibrate");
        assert!(phys_scint.allows_sub_sparrow_split());
        let pred_900 = phys_scint.predict_sigma_ch(900.0, 2.5);
        assert!(
            (pred_900 - true_sig_ch(900.0)).abs() < 0.4,
            "quadrature Theil-Sen + Cauchy IRLS should ignore broadened doublet: pred_900={pred_900:.2}, true={:.2}",
            true_sig_ch(900.0)
        );

        // Extrapolation margin is 0 inside anchor span and > 0 outside.
        assert_eq!(phys_scint.extrapolation_margin(662.0), 0.0);
        let extrap_hi = phys_scint.extrapolation_margin(2400.0);
        assert!(extrap_hi > 0.15 && extrap_hi <= EXTRAP_MARGIN_MAX);

        // Public summary matches internal prediction.
        let summary = model_scint.to_public_summary(42.0);
        assert_eq!(summary.kind(), ResolutionModelKind::Calibrated);
        assert_eq!(summary.anchor_count(), 5);
        assert!((summary.predict_sigma_ch(900.0, 2.5) - pred_900).abs() < 1e-9);
        let expected_fwhm = FWHM_PER_SIGMA * pred_900 * 2.5;
        assert!((summary.predict_fwhm_x(900.0) - expected_fwhm).abs() < 1e-9);

        // HPGe regime (8192 ch, dx = 0.3 keV, sigma ~ 0.08% of E)
        let evals_hpge = vec![
            make_eval(238.0, 1.4, 0.3, 400.0),
            make_eval(662.0, 1.8, 0.3, 600.0),
            make_eval(1461.0, 2.4, 0.3, 500.0),
            make_eval(2000.0, 2.7, 0.3, 450.0),
        ];
        let model_hpge =
            ResolutionModel::from_anchors(&evals_hpge, 0.0, 2457.6, 0.3, 0, 8192, 32.0);
        let phys_hpge = model_hpge
            .calibrated()
            .expect("HPGe model should calibrate");
        assert!(!phys_hpge.allows_sub_sparrow_split());
    }

    #[test]
    fn two_anchor_calibration_and_doublet_guard() {
        // Clean 2-anchor spectrum (Cs-137 662 + K-40 1461 keV)
        let clean_pair = vec![
            make_eval(662.0, 8.0, 2.5, 600.0),
            make_eval(1461.0, 11.8, 2.5, 500.0),
        ];
        let m_clean = ResolutionModel::from_anchors(&clean_pair, 0.0, 2560.0, 2.5, 0, 1024, 30.0);
        let s_clean = m_clean.to_public_summary(30.0);
        assert_eq!(s_clean.kind(), ResolutionModelKind::TwoAnchor);
        assert!((s_clean.predict_sigma_ch(662.0, 2.5) - 8.0).abs() < 0.05);
        assert!((s_clean.predict_sigma_ch(1461.0, 2.5) - 11.8).abs() < 0.05);

        // Contaminated 2-anchor spectrum (1 singlet + 1 severely broadened 2.2x doublet)
        // must fall back to SingleAnchor rather than corrupting the slope.
        let bad_pair = vec![
            make_eval(662.0, 8.0, 2.5, 600.0),
            make_eval(1461.0, 11.8 * 2.2, 2.5, 500.0),
        ];
        let m_bad = ResolutionModel::from_anchors(&bad_pair, 0.0, 2560.0, 2.5, 0, 1024, 30.0);
        assert_eq!(
            m_bad.to_public_summary(30.0).kind(),
            ResolutionModelKind::SingleAnchor
        );
    }

    #[test]
    fn public_summary_non_finite_queries_return_nan_cleanly() {
        let evals = vec![
            make_eval(250.0, 5.0, 2.5, 400.0),
            make_eval(662.0, 7.5, 2.5, 600.0),
            make_eval(1461.0, 11.0, 2.5, 500.0),
        ];
        let summary = ResolutionModel::from_anchors(&evals, 0.0, 2560.0, 2.5, 0, 1024, 30.0)
            .to_public_summary(40.0);
        assert!(summary.predict_sigma_x(f64::NAN).is_nan());
        assert!(summary.predict_sigma_x(f64::INFINITY).is_nan());
        assert!(summary.predict_fwhm_x(f64::NEG_INFINITY).is_nan());
        assert!(summary.predict_sigma_ch(662.0, f64::NAN).is_nan());
        assert!(summary.predict_sigma_ch(662.0, 0.0).is_nan());
        assert_eq!(summary.kind(), ResolutionModelKind::Calibrated);
        assert_eq!(summary.x0(), 0.0);
        assert_eq!(summary.x_span(), 2560.0);
        assert_eq!(summary.dx_med(), 2.5);
        assert!(summary.quadrature_coeffs().is_some());
        assert!(summary.single_anchor_ref().is_none());
        assert!(summary.prior_base_sig_ch().is_none());
        assert_eq!(summary.anchor_count(), 3);
        assert!(summary.anchor_t_range().is_some());
        assert_eq!(summary.n_eff(), 40.0);
    }
}
