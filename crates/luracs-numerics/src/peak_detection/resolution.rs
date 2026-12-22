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
use super::signal_utils::{FWHM_PER_SIGMA, f64_to_usize_saturating, usize_to_f64};
use crate::helpers::median;

const ANCHOR_MAX_REDUCED_LOSS: f64 = 4.0;
const ANCHOR_MAX_SE_SIGMA_REL: f64 = 0.16;

// Stage-2 clean singlet anchor selection & Cauchy IRLS thresholds.
const ANCHOR_MIN_DC: f64 = 80.0;
const CAUCHY_NEG_THRESH: f64 = 0.18;
const CAUCHY_POS_THRESH: f64 = 0.07;
const EXTRAP_MARGIN_MAX: f64 = 0.35;

// Extrapolation corridor widening cap and slope outside `[anchor_t_min, anchor_t_max]`.
const EXTRAP_MARGIN_SLOPE: f64 = 0.80;
const HUBER_NEG_THRESH: f64 = 0.25;

// Stage-1 asymmetric Huber IRLS relative-residual thresholds.
const HUBER_POS_THRESH: f64 = 0.15;

/// Minimum mid-spectrum relative resolution `σ_x / (x_mid − x_0)` for sub-Sparrow splitting
/// (scintillator regime). `HPGe` ≈ 0.07–0.1%, `CsI`/`NaI` ≈ 1.5–3%.
const SUB_SPARROW_MIN_RELATIVE_RESOLUTION: f64 = 0.005;

// 2-anchor doublet-contamination guard ratio.
const TWO_ANCHOR_MAX_OUTLIER_RATIO: f64 = 1.60;

pub(super) struct PhysicalResolution {
    /// Quadrature variance coefficients in `dx_med²` units: `σ_x² / dx_med² = a0 + a1*t + a2*t²`.
    a0: f64,
    a1: f64,
    a2: f64,
    anchor_count: usize,
    anchor_t_max: f64,
    anchor_t_min: f64,
    dx_med: f64,
    is_two_anchor: bool,
    x0: f64,
    x_span: f64,
}

/// Final channel-space detector resolution model used for look-elsewhere `N_eff`
/// calculation and width-corridor gating.
pub(super) enum ResolutionModel {
    /// Full quadrature Fano/scintillation curve fitted across `>= 3` (or `2`) clean anchors.
    Calibrated(PhysicalResolution),
    /// Dimensionless channel-count prior when zero strong anchors exist.
    Prior {
        x0: f64,
        x_span: f64,
        dx_med: f64,
        base_sig_ch: f64,
    },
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
}

/// Classification of how the blind detector-resolution curve was calibrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionModelKind {
    /// Full quadrature Fano/scintillation curve fitted across `>= 3` clean anchors.
    Calibrated,
    /// Dimensionless channel-count prior when zero clean anchors were available.
    Prior,
    /// Single-anchor Fano-like extrapolation from `1` clean anchor.
    SingleAnchor,
    /// Two-parameter quadrature Fano curve fitted across `2` well-separated clean anchors.
    TwoAnchor,
}

/// Public summary of the blind detector-resolution curve inferred during peak detection.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SelfCalibratedResolution {
    /// Quadrature variance coefficients `(a0, a1, a2)` in `dx_med²` units:
    /// `σ_x(t) = dx_med * sqrt(a0 + a1*t + a2*t²)` (populated for `Calibrated` / `TwoAnchor`).
    a0: f64,
    a1: f64,
    a2: f64,
    /// Number of clean singlet anchors used to build the model.
    anchor_count: usize,
    /// Normalized `[min_t, max_t]` span of the anchors (when `>= 1` anchor existed).
    anchor_t_range: Option<(f64, f64)>,
    /// Median channel spacing `dx_med`.
    dx_med: f64,
    /// Calibration regime actually achieved for this spectrum.
    kind: ResolutionModelKind,
    /// Effective number of independent Gaussian resolution elements above the LLD.
    n_eff: f64,
    /// Prior baseline `σ_ch` (populated for `Prior`).
    prior_base_sig_ch: Option<f64>,
    /// Single-anchor reference `(e_ref, sig_x_ref)` (populated for `SingleAnchor`).
    single_anchor_ref: Option<(f64, f64)>,
    /// Origin coordinate `x_0 = spectrum_x[i_lld]` used for normalized position `t`
    /// (affine-invariant and guaranteed at physical `E >= 0` even when `x[0] < 0`).
    x0: f64,
    /// Total spectral span `|x_max - x_0|`.
    x_span: f64,
}

impl PhysicalResolution {
    /// Sub-Sparrow blend splitting is only physically justified in the broad scintillator
    /// regime. On `HPGe`, width excess comes from Doppler-broadened escape/annihilation peaks
    /// and resolvable pairs go through the Rayleigh doublet rescue instead.
    pub(super) fn allows_sub_sparrow_split(&self) -> bool {
        self.relative_resolution_mid() >= SUB_SPARROW_MIN_RELATIVE_RESOLUTION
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
            .filter(|cand| {
                let dof = usize_to_f64(cand.hi.saturating_sub(cand.lo).saturating_sub(4).max(1));
                let t_e = ((cand.mu_x - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64);
                let rel_fwhm_ok = t_e < 0.12_f64
                    || (FWHM_PER_SIGMA * cand.sig_x) <= 0.35_f64 * (cand.mu_x - x0).max(dx_med);
                let lld_guard = f64_to_usize_saturating((3.5_f64 * cand.fit.sigma_u).ceil());
                cand.dc >= ANCHOR_MIN_DC
                    && cand.fit.se_sigma_rel <= ANCHOR_MAX_SE_SIGMA_REL
                    && (cand.fit.loss / dof) <= ANCHOR_MAX_REDUCED_LOSS
                    && cand.fit.sigma_u <= 0.70_f64 * max_sig_ch
                    && rel_fwhm_ok
                    && cand.apex > i_lld.saturating_add(lld_guard)
            })
            .collect();

        raw_anchors.sort_by_key(|cand| cand.apex);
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

    /// Smoothly widening corridor margin `m >= 0` when extrapolating outside the anchor span
    /// `[anchor_t_min, anchor_t_max]`. Returns `0.0` inside the anchor span.
    #[inline]
    pub(super) fn extrapolation_margin(&self, mu_x: f64) -> f64 {
        let norm_t = ((mu_x - self.x0).max(0.0_f64) / self.x_span).clamp(0.0_f64, 1.0_f64);
        let dist = (self.anchor_t_min - norm_t)
            .max(norm_t - self.anchor_t_max)
            .max(0.0_f64);
        (EXTRAP_MARGIN_SLOPE * dist).min(EXTRAP_MARGIN_MAX)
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

        let norm_t: Vec<f64> = anchors
            .iter()
            .map(|cand| ((cand.mu_x - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64))
            .collect();
        let min_t = norm_t.iter().copied().fold(f64::INFINITY, f64::min);
        let max_t = norm_t.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if max_t - min_t < 0.08_f64 {
            return None;
        }

        let sig_norm: Vec<f64> = anchors
            .iter()
            .map(|cand| (cand.sig_x / dx_med).max(1e-9_f64))
            .collect();
        let variances: Vec<f64> = sig_norm.iter().map(|&yi| yi * yi).collect();
        let min_v = variances.iter().copied().fold(f64::INFINITY, f64::min);
        let wt_base: Vec<f64> = anchors
            .iter()
            .map(|cand| 1.0_f64 / cand.fit.se_sigma_rel.powi(2).max(0.005_f64))
            .collect();

        // Breakdown-proof pairwise Theil-Sen initialization in `(t, v = σ²)` so broadened
        // doublets among small anchor sets cannot pull the initial curve onto themselves.
        let mut slopes: Vec<f64> = Vec::new();
        for (idx, (&ti, &vi)) in norm_t.iter().zip(variances.iter()).enumerate() {
            for (&tj, &vj) in norm_t
                .iter()
                .zip(variances.iter())
                .skip(idx.saturating_add(1))
            {
                let dt = tj - ti;
                if dt >= 0.04_f64 {
                    slopes.push(((vj - vi) / dt).max(0.0_f64));
                }
            }
        }
        slopes.sort_by(f64::total_cmp);
        let a1_init = slopes
            .get((slopes.len().saturating_mul(2)) / 5)
            .copied()
            .unwrap_or(0.0_f64);
        let mut intercepts: Vec<f64> = norm_t
            .iter()
            .zip(variances.iter())
            .map(|(&ti, &vi)| a1_init.mul_add(-ti, vi))
            .collect();
        intercepts.sort_by(f64::total_cmp);
        let a0_init = intercepts
            .get(intercepts.len() / 3)
            .copied()
            .unwrap_or(0.0_f64)
            .max((0.0225_f64 * min_v).max(1e-9_f64));

        let mut coeffs = (a0_init, a1_init, 0.0_f64);
        let mut wt = vec![0.0_f64; anchors.len()];
        let allow_quad = anchors.len() >= 10;

        // Asymmetric redescending Cauchy IRLS in variance space:
        // weight by `1 / (4 * v_pred)` so variance residuals optimize relative `σ` error.
        for iter in 0..15_usize {
            for (((wi, &wb), &ti), &yi) in wt
                .iter_mut()
                .zip(wt_base.iter())
                .zip(norm_t.iter())
                .zip(sig_norm.iter())
            {
                let v_pred = coeffs
                    .2
                    .mul_add(ti * ti, coeffs.1.mul_add(ti, coeffs.0))
                    .max(1e-12_f64);
                let y_pred = v_pred.sqrt();
                let rel = (yi - y_pred) / y_pred;
                let w_rob = if rel > CAUCHY_POS_THRESH {
                    (CAUCHY_POS_THRESH / rel).powi(2)
                } else if rel < -CAUCHY_NEG_THRESH {
                    (CAUCHY_NEG_THRESH / (-rel)).powi(2)
                } else {
                    1.0_f64
                };
                *wi = (wb * w_rob) / (4.0_f64 * v_pred);
            }
            coeffs = Self::fit_nnls_3(&norm_t, &variances, &wt, allow_quad && iter >= 4);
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

    /// Fit a 2-parameter quadrature Fano curve `a0 + a1 * t` when exactly 2 well-separated
    /// clean anchors exist, guarding against 1-singlet + 1-doublet contamination.
    fn fit_from_two_anchors(
        anchors: &[&EvaluatedCandidate],
        x0: f64,
        x_span: f64,
        dx_med: f64,
    ) -> Option<Self> {
        let [first_a, second_a] = anchors else {
            return None;
        };
        let mut pair = [*first_a, *second_a];
        let t_of = |cand: &EvaluatedCandidate| {
            ((cand.mu_x - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64)
        };
        if t_of(pair[0]) > t_of(pair[1]) {
            pair.swap(0, 1);
        }
        let t0 = t_of(pair[0]);
        let t1 = t_of(pair[1]);
        if t1 - t0 < 0.08_f64 {
            return None;
        }

        // Guard against one anchor being a broadened doublet: check mutual consistency
        // against single-anchor Fano scaling from the narrower anchor.
        let (narrow, other) = if pair[0].sig_x <= pair[1].sig_x {
            pair.into()
        } else {
            (pair[1], pair[0])
        };
        let e_ref = (narrow.mu_x - x0).max(20.0_f64 * dx_med);
        let pred_other = single_anchor_sigma_x(other.mu_x, x0, dx_med, e_ref, narrow.sig_x);
        if other.sig_x > TWO_ANCHOR_MAX_OUTLIER_RATIO * pred_other {
            return None;
        }

        let y0 = (pair[0].sig_x / dx_med).max(1e-9_f64);
        let y1 = (pair[1].sig_x / dx_med).max(1e-9_f64);
        let v0 = y0 * y0;
        let v1 = y1 * y1;
        let floor_a0 = (0.04_f64 * v0.min(v1)).max(1e-9_f64);
        let a1 = ((v1 - v0) / (t1 - t0)).max(0.0_f64);
        let a0 = a1.mul_add(-t0, v0).max(floor_a0);
        let a1_proj = if a0 <= floor_a0 + 1e-12_f64 && t1 > 1e-9_f64 {
            ((v1 - a0) / t1).max(0.0_f64)
        } else {
            a1
        };

        Some(Self {
            x0,
            x_span,
            dx_med,
            a0,
            a1: a1_proj,
            a2: 0.0_f64,
            anchor_count: 2,
            anchor_t_min: t0,
            anchor_t_max: t1,
            is_two_anchor: true,
        })
    }

    /// Fits non-negative weighted least squares on the quadrature basis `[1, t, t²]`.
    fn fit_nnls_3(
        norm_t: &[f64],
        variances: &[f64],
        weights: &[f64],
        allow_quad_t: bool,
    ) -> (f64, f64, f64) {
        // INVARIANT: Physical detector variance `sigma^2(t) = a0 + a1*t + a2*t^2`
        // requires `a0 >= floor_a0 > 0` (electronic noise), `a1 >= 0` (Fano/photon
        // statistics), and `a2 >= 0` (non-proportionality / gain drift).
        let min_v = variances.iter().copied().fold(f64::INFINITY, f64::min);
        let floor_a0 = (0.0225_f64 * min_v).max(1e-9_f64);
        let sum_w = weights.iter().sum::<f64>().max(1e-12_f64);
        let v_mean = weights
            .iter()
            .zip(variances.iter())
            .map(|(&wi, &vi)| wi * vi)
            .sum::<f64>()
            / sum_w;
        let mut best = (v_mean.max(floor_a0), 0.0_f64, 0.0_f64);
        let mut best_rss = weights
            .iter()
            .zip(variances.iter())
            .map(|(&wi, &vi)| wi * (vi - best.0).powi(2))
            .sum::<f64>();

        if let Some((rss, cand)) =
            Self::fit_nnls_linear(norm_t, variances, weights, sum_w, v_mean, floor_a0)
            && rss < best_rss
        {
            best_rss = rss;
            best = cand;
        }

        if allow_quad_t {
            let t2: Vec<f64> = norm_t.iter().map(|&ti| ti * ti).collect();
            if let Some((rss, cand)) =
                Self::fit_nnls_quad_only(&t2, variances, weights, sum_w, v_mean, floor_a0)
                && rss < best_rss
            {
                best_rss = rss;
                best = cand;
            }
            if let Some((rss, cand)) =
                Self::fit_nnls_full(norm_t, &t2, variances, weights, floor_a0)
                && rss < best_rss
            {
                best = cand;
            }
        }
        best
    }

    /// Candidate 3: full 3-term `a0 + a1 * t + a2 * t²` with `a0 >= floor_a0, a1 >= 0, a2 >= 0`.
    fn fit_nnls_full(
        norm_t: &[f64],
        t2: &[f64],
        variances: &[f64],
        weights: &[f64],
        floor_a0: f64,
    ) -> Option<(f64, (f64, f64, f64))> {
        let mut mat = [[0.0_f64; 3]; 3];
        let mut rhs = [0.0_f64; 3];
        for (((&wi, &ti), &qi), &vi) in weights
            .iter()
            .zip(norm_t.iter())
            .zip(t2.iter())
            .zip(variances.iter())
        {
            let phi = [1.0_f64, ti, qi];
            for (row_idx, &phi_r) in phi.iter().enumerate() {
                if let Some(rhs_slot) = rhs.get_mut(row_idx) {
                    *rhs_slot = (wi * vi).mul_add(phi_r, *rhs_slot);
                }
                if let Some(mat_row) = mat.get_mut(row_idx) {
                    for (slot, &phi_c) in mat_row.iter_mut().zip(phi.iter()) {
                        *slot = (wi * phi_r).mul_add(phi_c, *slot);
                    }
                }
            }
        }
        mat[1][1] += 1e-9_f64;
        mat[2][2] += 1e-9_f64;
        let [a0, a1, a2] = solve_linear(mat, rhs)?;
        if a0 < floor_a0 || a1 < 0.0_f64 || a2 < 0.0_f64 {
            return None;
        }
        let rss: f64 = weights
            .iter()
            .zip(norm_t.iter())
            .zip(t2.iter())
            .zip(variances.iter())
            .map(|(((&wi, &ti), &qi), &vi)| {
                let pred = a2.mul_add(qi, a1.mul_add(ti, a0));
                wi * (vi - pred).powi(2)
            })
            .sum();
        Some((rss, (a0, a1, a2)))
    }

    /// Candidate 1: physical Fano/scintillation quadrature law `a0 + a1 * t`.
    fn fit_nnls_linear(
        norm_t: &[f64],
        variances: &[f64],
        weights: &[f64],
        sum_w: f64,
        v_mean: f64,
        floor_a0: f64,
    ) -> Option<(f64, (f64, f64, f64))> {
        let t_mean = weights
            .iter()
            .zip(norm_t.iter())
            .map(|(&wi, &ti)| wi * ti)
            .sum::<f64>()
            / sum_w;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for ((&wi, &ti), &vi) in weights.iter().zip(norm_t.iter()).zip(variances.iter()) {
            let dt = ti - t_mean;
            num = (wi * dt).mul_add(vi - v_mean, num);
            den = (wi * dt).mul_add(dt, den);
        }
        if den <= 1e-12_f64 {
            return None;
        }
        let a1 = (num / den).max(0.0_f64);
        let a0 = a1.mul_add(-t_mean, v_mean).max(floor_a0);
        let a1_proj = if a0 <= floor_a0 + 1e-12_f64 {
            let mut n2 = 0.0_f64;
            let mut d2 = 0.0_f64;
            for ((&wi, &ti), &vi) in weights.iter().zip(norm_t.iter()).zip(variances.iter()) {
                n2 = (wi * ti).mul_add(vi - a0, n2);
                d2 = (wi * ti).mul_add(ti, d2);
            }
            if d2 > 1e-12_f64 {
                (n2 / d2).max(0.0_f64)
            } else {
                a1
            }
        } else {
            a1
        };
        let rss: f64 = weights
            .iter()
            .zip(norm_t.iter())
            .zip(variances.iter())
            .map(|((&wi, &ti), &vi)| wi * (vi - a1_proj.mul_add(ti, a0)).powi(2))
            .sum();
        Some((rss, (a0, a1_proj, 0.0_f64)))
    }

    /// Candidate 2: `a0 + a2 * t²` with `a0 >= floor_a0`, `a2 >= 0`.
    fn fit_nnls_quad_only(
        t2: &[f64],
        variances: &[f64],
        weights: &[f64],
        sum_w: f64,
        v_mean: f64,
        floor_a0: f64,
    ) -> Option<(f64, (f64, f64, f64))> {
        let t2m = weights
            .iter()
            .zip(t2.iter())
            .map(|(&wi, &qi)| wi * qi)
            .sum::<f64>()
            / sum_w;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for ((&wi, &qi), &vi) in weights.iter().zip(t2.iter()).zip(variances.iter()) {
            let dq = qi - t2m;
            num = (wi * dq).mul_add(vi - v_mean, num);
            den = (wi * dq).mul_add(dq, den);
        }
        if den <= 1e-12_f64 {
            return None;
        }
        let a2 = (num / den).max(0.0_f64);
        let a0 = a2.mul_add(-t2m, v_mean).max(floor_a0);
        let rss: f64 = weights
            .iter()
            .zip(t2.iter())
            .zip(variances.iter())
            .map(|((&wi, &qi), &vi)| wi * (vi - a2.mul_add(qi, a0)).powi(2))
            .sum();
        Some((rss, (a0, 0.0_f64, a2)))
    }

    #[inline]
    pub(super) fn predict_sigma_ch(&self, mu_x: f64, dx_c: f64) -> f64 {
        let norm_t = ((mu_x - self.x0).max(0.0_f64) / self.x_span).clamp(0.0_f64, 1.0_f64);
        let v_norm = self
            .a2
            .mul_add(norm_t * norm_t, self.a1.mul_add(norm_t, self.a0))
            .max(1e-12_f64);
        (v_norm.sqrt() * self.dx_med) / dx_c.max(1e-12_f64)
    }

    /// Dimensionless relative resolution `sigma_x(x_mid) / (x_mid - x_0)` at mid-spectrum.
    ///
    /// Unit- and offset-invariant: `HPGe` sits around `~0.1%`, `CsI`/`NaI`/`LaBr` around `~1-3%`.
    fn relative_resolution_mid(&self) -> f64 {
        let t_mid = 0.5_f64;
        let v_norm = self
            .a2
            .mul_add(t_mid * t_mid, self.a1.mul_add(t_mid, self.a0))
            .max(1e-12_f64);
        (v_norm.sqrt() * self.dx_med) / (t_mid * self.x_span).max(1e-12_f64)
    }
}

impl ResolutionModel {
    pub(super) const fn calibrated(&self) -> Option<&PhysicalResolution> {
        match self {
            Self::Calibrated(phys) => Some(phys),
            Self::SingleAnchor { .. } | Self::Prior { .. } => None,
        }
    }

    /// Effective number of independent Gaussian resolution elements above `i_lld`:
    /// `N_eff = max(1.0, sum_{i = i_lld}^{n - 1} 1 / (sqrt(2 * pi) * sigma_ch(i)))`.
    pub(super) fn effective_trials(&self, spectrum_x: &[f64], dx_all: &[f64], i_lld: usize) -> f64 {
        let len = spectrum_x.len().min(dx_all.len());
        if i_lld >= len {
            return 1.0_f64;
        }
        let inv_sqrt_2pi = 1.0_f64 / (2.0_f64 * std::f64::consts::PI).sqrt();
        let mut sum = 0.0_f64;
        for (idx, (&x_i, &dx_i)) in spectrum_x
            .iter()
            .zip(dx_all.iter())
            .enumerate()
            .take(len)
            .skip(i_lld)
        {
            sum += inv_sqrt_2pi / self.sigma_ch_at(idx, x_i, dx_i);
        }
        sum.max(1.0_f64)
    }

    pub(super) fn from_anchors(
        evals: &[EvaluatedCandidate],
        x0: f64,
        x_max: f64,
        dx_med: f64,
        i_lld: usize,
        len: usize,
        max_sig_ch: f64,
    ) -> Self {
        let x_span = (x_max - x0).abs().max(1e-12_f64);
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
            .min_by(|cand_a, cand_b| cand_a.fit.se_sigma_rel.total_cmp(&cand_b.fit.se_sigma_rel))
        {
            let anchor_t = ((best.mu_x - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64);
            return Self::SingleAnchor {
                x0,
                x_span,
                dx_med,
                e_ref: (best.mu_x - x0).max(20.0_f64 * dx_med),
                sig_x_ref: best.sig_x,
                max_sig_ch,
                anchor_t,
            };
        }
        Self::Prior {
            x0,
            x_span,
            dx_med,
            base_sig_ch: prior_base_sigma_ch(len),
        }
    }

    #[inline]
    fn sigma_ch_at(&self, idx: usize, x_i: f64, dx_i: f64) -> f64 {
        match self {
            Self::Calibrated(phys) => phys.predict_sigma_ch(x_i, dx_i).max(0.5_f64),
            Self::SingleAnchor {
                x0,
                dx_med,
                e_ref,
                sig_x_ref,
                max_sig_ch,
                ..
            } => {
                let sig_x = single_anchor_sigma_x(x_i, *x0, *dx_med, *e_ref, *sig_x_ref);
                (sig_x / dx_i.max(1e-12_f64)).clamp(0.5_f64, *max_sig_ch)
            }
            Self::Prior { base_sig_ch, .. } => prior_sigma_ch(idx, *base_sig_ch),
        }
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
                a0: 0.0_f64,
                a1: 0.0_f64,
                a2: 0.0_f64,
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
                a0: 0.0_f64,
                a1: 0.0_f64,
                a2: 0.0_f64,
                single_anchor_ref: None,
                prior_base_sig_ch: Some(*base_sig_ch),
                anchor_count: 0,
                anchor_t_range: None,
                n_eff,
            },
        }
    }
}

impl SelfCalibratedResolution {
    /// Returns the number of clean singlet anchors used to build the model.
    #[must_use]
    pub const fn anchor_count(&self) -> usize {
        self.anchor_count
    }

    /// Returns the normalized `[min_t, max_t]` span of the anchors, if at least one existed.
    #[must_use]
    pub const fn anchor_t_range(&self) -> Option<(f64, f64)> {
        self.anchor_t_range
    }

    /// Returns the median channel spacing `dx_med`.
    #[must_use]
    pub const fn dx_med(&self) -> f64 {
        self.dx_med
    }

    /// Returns the calibration regime actually achieved for this spectrum.
    #[must_use]
    pub const fn kind(&self) -> ResolutionModelKind {
        self.kind
    }

    /// Returns the effective number of independent Gaussian resolution elements above the LLD.
    #[must_use]
    pub const fn n_eff(&self) -> f64 {
        self.n_eff
    }

    /// Predicts Gaussian FWHM in `spectrum_x` units at coordinate `x`.
    #[must_use]
    pub fn predict_fwhm_x(&self, x: f64) -> f64 {
        FWHM_PER_SIGMA * self.predict_sigma_x(x)
    }

    /// Predicts Gaussian peak width `σ_ch` in local channel units at coordinate `x` with spacing `dx`.
    #[must_use]
    pub fn predict_sigma_ch(&self, x: f64, dx: f64) -> f64 {
        if !x.is_finite() || !dx.is_finite() || dx <= 0.0_f64 {
            return f64::NAN;
        }
        (self.predict_sigma_x(x) / dx.max(1e-12_f64)).max(0.5_f64)
    }

    /// Predicts Gaussian peak width `σ_x` in `spectrum_x` units at coordinate `x`.
    #[must_use]
    pub fn predict_sigma_x(&self, x: f64) -> f64 {
        if !x.is_finite() {
            return f64::NAN;
        }
        match self.kind {
            ResolutionModelKind::Calibrated | ResolutionModelKind::TwoAnchor => {
                let norm_t = ((x - self.x0).max(0.0_f64) / self.x_span.max(1e-12_f64))
                    .clamp(0.0_f64, 1.0_f64);
                let v_norm = self
                    .a2
                    .mul_add(norm_t * norm_t, self.a1.mul_add(norm_t, self.a0))
                    .max(1e-12_f64);
                v_norm.sqrt() * self.dx_med
            }
            ResolutionModelKind::SingleAnchor => {
                let (e_ref, sig_x_ref) = self.single_anchor_ref.unwrap_or((1.0_f64, self.dx_med));
                single_anchor_sigma_x(x, self.x0, self.dx_med, e_ref, sig_x_ref)
            }
            ResolutionModelKind::Prior => {
                let base = self.prior_base_sig_ch.unwrap_or(5.5_f64);
                let ch = f64_to_usize_saturating(
                    ((x - self.x0).max(0.0_f64) / self.dx_med.max(1e-12_f64)).round(),
                );
                prior_sigma_ch(ch, base) * self.dx_med
            }
        }
    }

    /// Returns the prior baseline `σ_ch` when `kind() == ResolutionModelKind::Prior`.
    #[must_use]
    pub const fn prior_base_sig_ch(&self) -> Option<f64> {
        self.prior_base_sig_ch
    }

    /// Returns the quadrature variance coefficients `(a0, a1, a2)` in `dx_med²` units when calibrated.
    ///
    /// Returns `None` for [`ResolutionModelKind::SingleAnchor`] and [`ResolutionModelKind::Prior`].
    #[must_use]
    pub const fn quadrature_coeffs(&self) -> Option<(f64, f64, f64)> {
        match self.kind {
            ResolutionModelKind::Calibrated | ResolutionModelKind::TwoAnchor => {
                Some((self.a0, self.a1, self.a2))
            }
            ResolutionModelKind::SingleAnchor | ResolutionModelKind::Prior => None,
        }
    }

    /// Returns the single-anchor reference `(e_ref, sig_x_ref)` when `kind() == ResolutionModelKind::SingleAnchor`.
    #[must_use]
    pub const fn single_anchor_ref(&self) -> Option<(f64, f64)> {
        self.single_anchor_ref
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
}

/// Fits a coarse `c0 + c1 * sqrt(x - x0)` width profile via asymmetric Huber IRLS
/// when at least 3 Pass-1 anchors are available.
fn fit_coarse_huber_profile(
    x_axis: &[f64],
    dx: &[f64],
    x0: f64,
    dx_med: f64,
    anchors: &[(usize, f64, f64, f64)],
) -> Vec<f64> {
    let mut anchor_x: Vec<f64> = anchors
        .iter()
        .map(|anchor| (anchor.1 - x0).max(0.0_f64))
        .collect();
    let mut anchor_sx: Vec<f64> = anchors.iter().map(|anchor| anchor.2).collect();

    let ratios: Vec<f64> = anchor_x
        .iter()
        .zip(anchor_sx.iter())
        .map(|(&xi, &sxi)| sxi / xi.max(10.0_f64 * dx_med).sqrt())
        .collect();
    let med_r = median(&ratios);
    let filtered: Vec<(f64, f64)> = anchor_x
        .iter()
        .copied()
        .zip(anchor_sx.iter().copied())
        .zip(ratios.iter().copied())
        .filter(|&(_, ratio)| ratio >= 0.35_f64 * med_r && ratio <= 2.2_f64 * med_r)
        .map(|(pair, _)| pair)
        .collect();
    if filtered.len() >= 2 {
        anchor_x = filtered.iter().map(|pair| pair.0).collect();
        anchor_sx = filtered.iter().map(|pair| pair.1).collect();
    }

    let sqx: Vec<f64> = anchor_x.iter().map(|&val| val.sqrt()).collect();
    let min_sx = anchor_sx.iter().copied().fold(f64::INFINITY, f64::min);
    let mut w_ir = vec![1.0_f64; anchor_x.len()];
    let mut c0 = min_sx;
    let mut c1 = 0.0_f64;

    for _ in 0..10_usize {
        let sum_w = w_ir.iter().sum::<f64>().max(1e-12_f64);
        let sx_mean = w_ir
            .iter()
            .zip(sqx.iter())
            .map(|(&weight, &sqrt_e)| weight * sqrt_e)
            .sum::<f64>()
            / sum_w;
        let sy_mean = w_ir
            .iter()
            .zip(anchor_sx.iter())
            .map(|(&weight, &sig_val)| weight * sig_val)
            .sum::<f64>()
            / sum_w;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for ((&weight, &sqrt_e), &sig_val) in w_ir.iter().zip(sqx.iter()).zip(anchor_sx.iter()) {
            let dq = sqrt_e - sx_mean;
            num = (weight * dq).mul_add(sig_val - sy_mean, num);
            den = (weight * dq).mul_add(dq, den);
        }
        c1 = if den > 1e-12_f64 {
            (num / den).max(0.0_f64)
        } else {
            0.0_f64
        };
        c0 = c1.mul_add(-sx_mean, sy_mean).max(0.05_f64 * min_sx);

        for ((wi, &sqrt_e), &sig_val) in w_ir.iter_mut().zip(sqx.iter()).zip(anchor_sx.iter()) {
            let pred = c1.mul_add(sqrt_e, c0).max(1e-9_f64);
            let rel = (sig_val - pred) / pred;
            // Asymmetric Huber: penalize positive doublet outliers tighter than negative
            *wi = if rel > HUBER_POS_THRESH {
                HUBER_POS_THRESH / rel
            } else if rel < -HUBER_NEG_THRESH {
                -HUBER_NEG_THRESH / rel
            } else {
                1.0_f64
            };
        }
    }

    x_axis
        .iter()
        .zip(dx.iter())
        .map(|(&xi, &dxi)| {
            let sig_x = c1.mul_add((xi - x0).max(0.0_f64).sqrt(), c0);
            (sig_x / dxi).clamp(0.70_f64, 28.0_f64)
        })
        .collect()
}

/// 2-anchor coarse quadrature fit when both anchors are well separated and mutually consistent.
fn fit_coarse_two_anchor_profile(
    x_axis: &[f64],
    dx: &[f64],
    x0: f64,
    x_span: f64,
    dx_med: f64,
    first_a: (usize, f64, f64, f64),
    second_a: (usize, f64, f64, f64),
) -> Option<Vec<f64>> {
    let mut pair = [
        (
            ((first_a.1 - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64),
            first_a.2,
        ),
        (
            ((second_a.1 - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64),
            second_a.2,
        ),
    ];
    if pair[0].0 > pair[1].0 {
        pair.swap(0, 1);
    }
    let (t0, sx0) = pair[0];
    let (t1, sx1) = pair[1];
    if t1 - t0 < 0.08_f64 {
        return None;
    }
    let v0 = sx0 * sx0;
    let v1 = sx1 * sx1;
    let a1 = ((v1 - v0) / (t1 - t0)).max(0.0_f64);
    let a0 = a1.mul_add(-t0, v0).max(0.15_f64 * v0.min(v1));
    let (narrow_t, narrow_sx, other_t, other_sx) = if sx0 <= sx1 {
        (t0, sx0, t1, sx1)
    } else {
        (t1, sx1, t0, sx0)
    };
    let e_ref = (narrow_t * x_span).max(20.0_f64 * dx_med);
    let pred_other =
        single_anchor_sigma_x(other_t.mul_add(x_span, x0), x0, dx_med, e_ref, narrow_sx);
    if other_sx > TWO_ANCHOR_MAX_OUTLIER_RATIO * pred_other {
        return None;
    }
    Some(
        x_axis
            .iter()
            .zip(dx.iter())
            .map(|(&xi, &dxi)| {
                let norm_t = ((xi - x0).max(0.0_f64) / x_span).clamp(0.0_f64, 1.0_f64);
                let sig_x = a1.mul_add(norm_t, a0).max(1e-12_f64).sqrt();
                (sig_x / dxi).clamp(0.70_f64, 28.0_f64)
            })
            .collect(),
    )
}

/// Fits a coarse per-channel width prediction `σ_pred[i]` (in channels) from
/// Pass-1 matched-filter anchors `(idx, x_i, s_x, s_ch)`.
pub(super) fn fit_resolution_profile(
    x_axis: &[f64],
    dx: &[f64],
    first_nz: usize,
    anchors: &[(usize, f64, f64, f64)],
) -> Vec<f64> {
    let len = x_axis.len();
    let (Some(&x_first), Some(&x_last)) = (x_axis.first(), x_axis.last()) else {
        return Vec::new();
    };
    let dx_med = median(dx).max(1e-12_f64);
    let x0 = x_axis
        .get(first_nz.min(len.saturating_sub(1)))
        .copied()
        .unwrap_or(x_first);
    let x_span = (x_last - x0).abs().max(1e-12_f64);

    if anchors.len() >= 3 {
        return fit_coarse_huber_profile(x_axis, dx, x0, dx_med, anchors);
    }

    if let [first_a, second_a] = anchors
        && let Some(profile) =
            fit_coarse_two_anchor_profile(x_axis, dx, x0, x_span, dx_med, *first_a, *second_a)
    {
        return profile;
    }

    if let Some(&(_, x_a, sx_a, _)) = anchors.first() {
        let e_ref = (x_a - x0).max(20.0_f64 * dx_med);
        return x_axis
            .iter()
            .zip(dx.iter())
            .map(|(&xi, &dxi)| {
                let sig_x = single_anchor_sigma_x(xi, x0, dx_med, e_ref, sx_a);
                (sig_x / dxi).clamp(0.70_f64, 28.0_f64)
            })
            .collect();
    }

    let base = prior_base_sigma_ch(len);
    (0..len).map(|idx| prior_sigma_ch(idx, base)).collect()
}

/// Default channel-count prior baseline width (`σ_ch`) when zero strong anchors exist.
#[inline]
const fn prior_base_sigma_ch(len: usize) -> f64 {
    if len >= 4000 { 1.8_f64 } else { 5.5_f64 }
}

/// Evaluate the dimensionless channel-count prior `σ_ch(idx)` at channel `idx`.
#[inline]
fn prior_sigma_ch(idx: usize, base_sig_ch: f64) -> f64 {
    (base_sig_ch * (usize_to_f64(idx.max(30)) / 200.0_f64).sqrt()).clamp(0.80_f64, 24.0_f64)
}

/// Fano-like single-anchor extrapolation in `x`-units when only `1` anchor exists.
#[inline]
fn single_anchor_sigma_x(x_i: f64, x0: f64, dx_med: f64, e_ref: f64, sig_x_ref: f64) -> f64 {
    let e_eff = (x_i - x0).max(20.0_f64 * dx_med);
    sig_x_ref * 0.65_f64.mul_add((e_eff / e_ref).sqrt(), 0.35_f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peak_detection::cash_solver::SingleFit;

    fn make_eval(mu_x: f64, sig_ch: f64, dx: f64, dc: f64) -> EvaluatedCandidate {
        let apex = f64_to_usize_saturating((mu_x / dx).round());
        EvaluatedCandidate {
            lo: apex.saturating_sub(15),
            clipped_l: false,
            apex,
            hi: apex.saturating_add(15),
            dx_c: dx,
            fit: SingleFit {
                b0: 20.0_f64,
                b1: 0.0_f64,
                amp: 500.0_f64,
                mu_u: 0.0_f64,
                sigma_u: sig_ch,
                loss: 20.0_f64,
                se_sigma_rel: 0.03_f64,
            },
            c0: 20.0_f64 + dc,
            dc,
            snr_currie: 25.0_f64,
            mu_x,
            sig_x: sig_ch * dx,
            sigma_pred: None,
        }
    }

    #[test]
    fn fit_resolution_profile_resists_broadened_doublet_and_handles_fallbacks() {
        let len = 1024_usize;
        let x_axis: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) * 2.0_f64).collect();
        let dx = vec![2.0_f64; len];

        // True width law: sigma_x(x) = 3.0 + 0.55 * sqrt(x).
        let true_sig_ch = |xi: f64| 0.55_f64.mul_add(xi.sqrt(), 3.0_f64) / 2.0_f64;
        let mut anchors = vec![
            (
                100_usize,
                200.0_f64,
                true_sig_ch(200.0_f64) * 2.0_f64,
                true_sig_ch(200.0_f64),
            ),
            (
                250_usize,
                500.0_f64,
                true_sig_ch(500.0_f64) * 2.0_f64,
                true_sig_ch(500.0_f64),
            ),
            (
                500_usize,
                1000.0_f64,
                true_sig_ch(1000.0_f64) * 2.0_f64,
                true_sig_ch(1000.0_f64),
            ),
            (
                750_usize,
                1500.0_f64,
                true_sig_ch(1500.0_f64) * 2.0_f64,
                true_sig_ch(1500.0_f64),
            ),
            // Broadened doublet outlier (1.8x wider than true singlet law)
            (
                400_usize,
                800.0_f64,
                true_sig_ch(800.0_f64) * 2.0_f64 * 1.8_f64,
                true_sig_ch(800.0_f64) * 1.8_f64,
            ),
        ];

        let pred = fit_resolution_profile(&x_axis, &dx, 0, &anchors);
        let pred_500 = pred.get(500).copied().unwrap();
        let err_at_500 = (pred_500 - true_sig_ch(1000.0_f64)).abs() / true_sig_ch(1000.0_f64);
        assert!(
            err_at_500 < 0.08_f64,
            "asymmetric Huber IRLS should resist broadened doublet outlier: pred={}, true={}",
            pred_500,
            true_sig_ch(1000.0_f64)
        );

        // Two-anchor coarse quadrature fit
        let two_anchors = vec![
            anchors.first().copied().unwrap(),
            anchors.get(2).copied().unwrap(),
        ];
        let pred_2 = fit_resolution_profile(&x_axis, &dx, 0, &two_anchors);
        assert!((pred_2.get(100).copied().unwrap() - true_sig_ch(200.0_f64)).abs() < 0.15_f64);
        assert!((pred_2.get(500).copied().unwrap() - true_sig_ch(1000.0_f64)).abs() < 0.15_f64);

        // Single-anchor fallback should match anchor width at anchor position.
        anchors.truncate(1);
        let pred_1 = fit_resolution_profile(&x_axis, &dx, 0, &anchors);
        assert!((pred_1.get(100).copied().unwrap() - true_sig_ch(200.0_f64)).abs() < 1e-6_f64);

        // Zero-anchor fallback should return finite, positive prior widths.
        let pred_0 = fit_resolution_profile(&x_axis, &dx, 0, &[]);
        assert!(
            pred_0
                .iter()
                .all(|&sig_val| sig_val.is_finite() && sig_val >= 0.80_f64)
        );
    }

    #[test]
    fn physical_resolution_quadrature_resists_doublet_and_classifies_regimes() {
        // Scintillator regime (1024 ch, dx = 2.5 keV, quadrature law sigma_ch = sqrt(4 + 0.09*E))
        let true_sig_ch = |energy: f64| 0.09_f64.mul_add(energy, 4.0_f64).sqrt();
        let evals_scint = vec![
            make_eval(250.0_f64, true_sig_ch(250.0_f64), 2.5_f64, 400.0_f64),
            make_eval(662.0_f64, true_sig_ch(662.0_f64), 2.5_f64, 600.0_f64),
            make_eval(1173.0_f64, true_sig_ch(1173.0_f64), 2.5_f64, 500.0_f64),
            make_eval(1461.0_f64, true_sig_ch(1461.0_f64), 2.5_f64, 450.0_f64),
            // Contaminated doublet (1.6x wider)
            make_eval(
                900.0_f64,
                true_sig_ch(900.0_f64) * 1.6_f64,
                2.5_f64,
                500.0_f64,
            ),
        ];
        let model_scint = ResolutionModel::from_anchors(
            &evals_scint,
            0.0_f64,
            2560.0_f64,
            2.5_f64,
            0,
            1024,
            30.0_f64,
        );
        let phys_scint = model_scint
            .calibrated()
            .expect("scintillator model should calibrate");
        assert!(phys_scint.allows_sub_sparrow_split());
        let pred_900 = phys_scint.predict_sigma_ch(900.0_f64, 2.5_f64);
        assert!(
            (pred_900 - true_sig_ch(900.0_f64)).abs() < 0.4_f64,
            "quadrature Theil-Sen + Cauchy IRLS should ignore broadened doublet: pred_900={pred_900:.2}, true={:.2}",
            true_sig_ch(900.0_f64)
        );

        // Extrapolation margin is 0 inside anchor span and > 0 outside.
        assert_eq!(phys_scint.extrapolation_margin(662.0_f64), 0.0_f64);
        let extrap_hi = phys_scint.extrapolation_margin(2400.0_f64);
        assert!(extrap_hi > 0.15_f64 && extrap_hi <= EXTRAP_MARGIN_MAX);

        // Public summary matches internal prediction.
        let summary = model_scint.to_public_summary(42.0_f64);
        assert_eq!(summary.kind(), ResolutionModelKind::Calibrated);
        assert_eq!(summary.anchor_count(), 5);
        assert!((summary.predict_sigma_ch(900.0_f64, 2.5_f64) - pred_900).abs() < 1e-9_f64);
        let expected_fwhm = FWHM_PER_SIGMA * pred_900 * 2.5_f64;
        assert!((summary.predict_fwhm_x(900.0_f64) - expected_fwhm).abs() < 1e-9_f64);

        // HPGe regime (8192 ch, dx = 0.3 keV, sigma ~ 0.08% of E)
        let evals_hpge = vec![
            make_eval(238.0_f64, 1.4_f64, 0.3_f64, 400.0_f64),
            make_eval(662.0_f64, 1.8_f64, 0.3_f64, 600.0_f64),
            make_eval(1461.0_f64, 2.4_f64, 0.3_f64, 500.0_f64),
            make_eval(2000.0_f64, 2.7_f64, 0.3_f64, 450.0_f64),
        ];
        let model_hpge = ResolutionModel::from_anchors(
            &evals_hpge,
            0.0_f64,
            2457.6_f64,
            0.3_f64,
            0,
            8192,
            32.0_f64,
        );
        let phys_hpge = model_hpge
            .calibrated()
            .expect("HPGe model should calibrate");
        assert!(!phys_hpge.allows_sub_sparrow_split());
    }

    #[test]
    fn public_summary_non_finite_queries_return_nan_cleanly() {
        let evals = vec![
            make_eval(250.0_f64, 5.0_f64, 2.5_f64, 400.0_f64),
            make_eval(662.0_f64, 7.5_f64, 2.5_f64, 600.0_f64),
            make_eval(1461.0_f64, 11.0_f64, 2.5_f64, 500.0_f64),
        ];
        let summary =
            ResolutionModel::from_anchors(&evals, 0.0_f64, 2560.0_f64, 2.5_f64, 0, 1024, 30.0_f64)
                .to_public_summary(40.0_f64);
        assert!(summary.predict_sigma_x(f64::NAN).is_nan());
        assert!(summary.predict_sigma_x(f64::INFINITY).is_nan());
        assert!(summary.predict_fwhm_x(f64::NEG_INFINITY).is_nan());
        assert!(summary.predict_sigma_ch(662.0_f64, f64::NAN).is_nan());
        assert!(summary.predict_sigma_ch(662.0_f64, 0.0_f64).is_nan());
        assert_eq!(summary.kind(), ResolutionModelKind::Calibrated);
        assert_eq!(summary.x0(), 0.0_f64);
        assert_eq!(summary.x_span(), 2560.0_f64);
        assert_eq!(summary.dx_med(), 2.5_f64);
        assert!(summary.quadrature_coeffs().is_some());
        assert!(summary.single_anchor_ref().is_none());
        assert!(summary.prior_base_sig_ch().is_none());
        assert_eq!(summary.anchor_count(), 3);
        assert!(summary.anchor_t_range().is_some());
        assert_eq!(summary.n_eff(), 40.0_f64);
    }

    #[test]
    fn two_anchor_calibration_and_doublet_guard() {
        // Clean 2-anchor spectrum (Cs-137 662 + K-40 1461 keV)
        let clean_pair = vec![
            make_eval(662.0_f64, 8.0_f64, 2.5_f64, 600.0_f64),
            make_eval(1461.0_f64, 11.8_f64, 2.5_f64, 500.0_f64),
        ];
        let m_clean = ResolutionModel::from_anchors(
            &clean_pair,
            0.0_f64,
            2560.0_f64,
            2.5_f64,
            0,
            1024,
            30.0_f64,
        );
        let s_clean = m_clean.to_public_summary(30.0_f64);
        assert_eq!(s_clean.kind(), ResolutionModelKind::TwoAnchor);
        assert!((s_clean.predict_sigma_ch(662.0_f64, 2.5_f64) - 8.0_f64).abs() < 0.05_f64);
        assert!((s_clean.predict_sigma_ch(1461.0_f64, 2.5_f64) - 11.8_f64).abs() < 0.05_f64);

        // Contaminated 2-anchor spectrum (1 singlet + 1 severely broadened 2.2x doublet)
        // must fall back to SingleAnchor rather than corrupting the slope.
        let bad_pair = vec![
            make_eval(662.0_f64, 8.0_f64, 2.5_f64, 600.0_f64),
            make_eval(1461.0_f64, 11.8_f64 * 2.2_f64, 2.5_f64, 500.0_f64),
        ];
        let m_bad = ResolutionModel::from_anchors(
            &bad_pair, 0.0_f64, 2560.0_f64, 2.5_f64, 0, 1024, 30.0_f64,
        );
        assert_eq!(
            m_bad.to_public_summary(30.0_f64).kind(),
            ResolutionModelKind::SingleAnchor
        );
    }
}
