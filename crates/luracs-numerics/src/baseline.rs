//! Non-parametric spectroscopy continuum baseline estimation (`SNIP` and `arPLS`).
//!
//! Wraps [`rslmfit::baseline`] with gamma-spectroscopy channel-scaling heuristics,
//! non-negativity clamping, and continuum subtraction helpers:
//!
//! - [`ContinuumMethod::Snip`]: Decreasing-window Log-Log-Square-root (`LLS`)
//!   Statistics-sensitive Non-linear Iterative Peak-clipping (Ryan et al. 1988;
//!   Morháč et al. 1997).
//! - [`ContinuumMethod::Arpls`]: Asymmetrically Reweighted Penalized Least Squares
//!   (`arPLS`, Baek et al. 2015) using an $O(N)$ pentadiagonal Whittaker smoother
//!   (Eilers 2003) with resolution-invariant $\lambda \propto N^4$ scaling.
//!
//! # References
//! - Ryan, C. G., Clayton, E., Griffin, W. L., Sie, S. H., & Cousens, D. R. (1988),
//!   *"SNIP, a statistics-sensitive background treatment for the quantitative analysis
//!   of PIXE spectra in geoscience applications"*, *Nucl. Instrum. Methods Phys. Res. B*
//!   34(3), 396–402 (<https://doi.org/10.1016/0168-583X(88)90063-8>).
//! - Morháč, M., Kliman, J., Matoušek, V., Veselský, M., & Turzo, I. (1997),
//!   *"Background elimination methods for multidimensional coincidence $\gamma$-ray spectra"*,
//!   *Nucl. Instrum. Methods Phys. Res. A* 401(1), 113–132
//!   (<https://doi.org/10.1016/S0168-9002(97)01023-1>).
//! - Eilers, P. H. C. (2003), *"A perfect smoother"*, *Anal. Chem.* 75(14), 3631–3636
//!   (<https://doi.org/10.1021/ac034173t>).
//! - Baek, S.-J., Park, A., Ahn, Y.-J., & Choo, J. (2015), *"Baseline correction using
//!   asymmetrically reweighted penalized least squares smoothing"*, *Analyst* 140(1),
//!   250–257 (<https://doi.org/10.1039/c4an01061b>).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Non-parametric continuum baseline estimation algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ContinuumMethod {
    /// Decreasing-window LLS-operator `SNIP` peak clipping (Ryan et al. 1988; Morháč et al. 1997).
    #[default]
    Snip,
    /// FWHM-adaptive per-channel `SNIP` peak clipping (Morháč et al. 1997).
    AdaptiveSnip,
    /// Asymmetrically Reweighted Penalized Least Squares (`arPLS`, Baek et al. 2015).
    Arpls,
    /// Adaptive Smoothness Penalized Least Squares (`asPLS`, Zhang et al. 2020).
    Aspls,
    /// 1D morphological opening / Rolling Ball baseline (Sternberg 1983; Kneen & Annegarn 1996).
    RollingBall,
    /// Improved iterative morphological opening (`IMor`, Dai et al. 2018).
    Imor,
    /// Wavelet CWT peak-classified Whittaker baseline (`FABC`, Cobas et al. 2006).
    Fabc,
    /// Baseline Estimation And Denoising with Sparsity (`BEADS`, Ning et al. 2014).
    Beads,
    /// Global Compton / Shirley cumulative step continuum (Shirley 1972).
    ShirleyStep,
}

impl ContinuumMethod {
    /// All supported continuum estimation methods in display order.
    pub const ALL: [Self; 9] = [
        Self::Snip,
        Self::AdaptiveSnip,
        Self::Arpls,
        Self::Aspls,
        Self::RollingBall,
        Self::Imor,
        Self::Fabc,
        Self::Beads,
        Self::ShirleyStep,
    ];

    /// Canonical string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Snip => "SNIP",
            Self::AdaptiveSnip => "Adaptive SNIP",
            Self::Arpls => "arPLS",
            Self::Aspls => "asPLS",
            Self::RollingBall => "Rolling Ball",
            Self::Imor => "IMor",
            Self::Fabc => "FABC",
            Self::Beads => "BEADS",
            Self::ShirleyStep => "Shirley Step",
        }
    }
}

impl fmt::Display for ContinuumMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ContinuumMethod {
    type Err = ContinuumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "snip" => Ok(Self::Snip),
            "adaptive_snip" | "adaptive-snip" | "adaptive snip" => Ok(Self::AdaptiveSnip),
            "arpls" | "ar_pls" | "ar-pls" => Ok(Self::Arpls),
            "aspls" | "as_pls" | "as-pls" => Ok(Self::Aspls),
            "rolling_ball" | "rolling-ball" | "rolling ball" | "rollingball" => {
                Ok(Self::RollingBall)
            }
            "imor" => Ok(Self::Imor),
            "fabc" => Ok(Self::Fabc),
            "beads" => Ok(Self::Beads),
            "shirley" | "shirley_step" | "shirley-step" | "shirley step" => Ok(Self::ShirleyStep),
            _ => Err(ContinuumError::InvalidParameter("unknown continuum method")),
        }
    }
}

/// Configuration parameters for [`estimate_continuum_baseline`] and [`subtract_continuum_baseline`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContinuumBaselineConfig {
    /// Maximum `SNIP` clipping half-window in channels (`None` auto-scales with spectrum length).
    pub max_half_window: Option<usize>,
    /// Apply decreasing window sweep $M \to 1$ in `SNIP` (Morháč et al. 1997).
    pub snip_decreasing: bool,
    /// Apply Log-Log-Square-root (`LLS`) dynamic-range compression in `SNIP` (Ryan et al. 1988).
    pub snip_lls_transform: bool,
    /// Multiplier applied to per-channel `FWHM` in [`ContinuumMethod::AdaptiveSnip`] (default `1.5`).
    pub adaptive_snip_fwhm_mult: f64,
    /// Second-difference Whittaker roughness penalty $\lambda > 0$ for `arPLS` / `asPLS` / `FABC` / `BEADS`
    /// (`None` auto-scales with channel count).
    pub arpls_lambda: Option<f64>,
    /// Maximum reweighting iterations for iterative penalized baselines (`arPLS`, `asPLS`, `IMor`, `BEADS`, `ShirleyStep`).
    pub arpls_max_iter: usize,
    /// Relative convergence tolerance for iterative baselines.
    pub arpls_tol: f64,
    /// Apply scale-equivariant Poisson square-root variance stabilization (`sqrt(y)` -> `z^2`)
    /// around `arPLS`/`asPLS` so baseline noise is homoscedastic across low- and high-energy channels.
    pub arpls_variance_stabilize: bool,
    /// Half-width radius in channels for [`ContinuumMethod::RollingBall`] and [`ContinuumMethod::Imor`]
    /// (`None` auto-scales like [`default_snip_half_window`]).
    pub rolling_ball_radius: Option<usize>,
    /// Peak-asymmetry parameter $r \ge 1$ for [`ContinuumMethod::Beads`] (default `6.0`).
    pub beads_asymmetry: f64,
    /// Clamp estimated continuum (and subtracted residuals) to `>= 0.0`.
    pub clamp_non_negative: bool,
}

impl Default for ContinuumBaselineConfig {
    fn default() -> Self {
        Self {
            max_half_window: None,
            snip_decreasing: true,
            snip_lls_transform: true,
            adaptive_snip_fwhm_mult: 1.5,
            arpls_lambda: None,
            arpls_max_iter: 50,
            arpls_tol: 1e-6,
            arpls_variance_stabilize: true,
            rolling_ball_radius: None,
            beads_asymmetry: 6.0,
            clamp_non_negative: true,
        }
    }
}

/// Error returned by continuum baseline estimation routines.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ContinuumError {
    /// Input spectrum slice is empty.
    #[error("spectrum cannot be empty")]
    EmptySpectrum,
    /// Input spectrum contains `NaN` or `±Infinity`.
    #[error("spectrum contains non-finite values")]
    NonFiniteInput,
    /// An algorithm hyperparameter was out of range.
    #[error("invalid continuum baseline parameter: {0}")]
    InvalidParameter(&'static str),
}

/// Default `SNIP` clipping half-window (in channels) for an `n_channels` MCA spectrum.
///
/// Scales with channel count (`n_channels / 20`, clamped to `[14, 128]`,
/// and bounded above by `(n_channels - 1) / 2` on tiny arrays) so decreasing-window
/// sweeps (`M -> 1`) strip both wide scintillator multiplets and narrow semiconductor peaks.
#[must_use]
pub fn default_snip_half_window(n_channels: usize) -> usize {
    if n_channels <= 2 {
        return 1;
    }
    let max_valid = ((n_channels - 1) / 2).max(1);
    (n_channels / 20).clamp(14, 128).min(max_valid)
}

/// Default `arPLS` Whittaker roughness penalty `lambda` for an `n_channels` MCA spectrum.
///
/// Scales quadratically with channel count (`4e3 * (N / 512)^2`, clamped to `[2e3, 2e7]`),
/// matching practical MCA binning across 256-channel scintillators through 16k-channel `HPGe` spectra.
#[must_use]
pub fn default_arpls_lambda(n_channels: usize) -> f64 {
    let ratio = (n_channels.max(16) as f64) / 512.0;
    (4_000.0 * ratio.powi(2)).clamp(2_000.0, 2e7)
}

/// Estimates the smooth Compton / ambient continuum baseline underneath photopeaks in `y`.
///
/// # Errors
///
/// Returns [`ContinuumError::EmptySpectrum`] if `y` is empty, [`ContinuumError::NonFiniteInput`]
/// if `y` contains `NaN`/`Infinity`, or [`ContinuumError::InvalidParameter`] if an explicit
/// window or `arpls_lambda` is non-positive.
pub fn estimate_continuum_baseline(
    y: &[f64],
    method: ContinuumMethod,
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    if y.is_empty() {
        return Err(ContinuumError::EmptySpectrum);
    }
    if y.iter().any(|v| !v.is_finite()) {
        return Err(ContinuumError::NonFiniteInput);
    }
    if y.len() <= 2 {
        let mut tiny = y.to_vec();
        if config.clamp_non_negative {
            for v in &mut tiny {
                *v = v.max(0.0);
            }
        }
        return Ok(tiny);
    }

    let mut baseline = match method {
        ContinuumMethod::Snip => {
            let hw = resolve_half_window(config.max_half_window, y.len())?;
            rslmfit::baseline::snip(
                y,
                hw,
                config.snip_decreasing,
                config.snip_lls_transform,
            )
            .map_err(|_| ContinuumError::InvalidParameter("rslmfit::baseline::snip failed"))?
        }
        ContinuumMethod::AdaptiveSnip => {
            let hw_max = resolve_half_window(config.max_half_window, y.len())?;
            // Default sqrt(E) channel-width profile when no instrument resolution curve is supplied.
            let n = y.len();
            let fwhm_ch: Vec<f64> = (0..n)
                .map(|i| {
                    let frac = ((i + 1) as f64 / (n as f64)).sqrt();
                    (frac * (hw_max as f64)).max(2.0)
                })
                .collect();
            adaptive_snip_impl(y, &fwhm_ch, config.adaptive_snip_fwhm_mult, config.snip_lls_transform)
        }
        ContinuumMethod::Arpls => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let max_iter = config.arpls_max_iter.max(1);
            let tol = resolve_tol(config.arpls_tol);
            if config.arpls_variance_stabilize && y.iter().all(|&v| v >= 0.0) {
                let sqrt_y: Vec<f64> = y.iter().map(|&v| v.sqrt()).collect();
                let z = rslmfit::baseline::arpls(&sqrt_y, lam, max_iter, tol).map_err(|_| {
                    ContinuumError::InvalidParameter("rslmfit::baseline::arpls failed")
                })?;
                z.into_iter().map(|zi| zi.max(0.0).powi(2)).collect()
            } else {
                rslmfit::baseline::arpls(y, lam, max_iter, tol).map_err(|_| {
                    ContinuumError::InvalidParameter("rslmfit::baseline::arpls failed")
                })?
            }
        }
        ContinuumMethod::Aspls => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let max_iter = config.arpls_max_iter.max(1);
            let tol = resolve_tol(config.arpls_tol);
            if config.arpls_variance_stabilize && y.iter().all(|&v| v >= 0.0) {
                let sqrt_y: Vec<f64> = y.iter().map(|&v| v.sqrt()).collect();
                let z = aspls_impl(&sqrt_y, lam, max_iter, tol);
                z.into_iter().map(|zi| zi.max(0.0).powi(2)).collect()
            } else {
                aspls_impl(y, lam, max_iter, tol)
            }
        }
        ContinuumMethod::RollingBall => {
            let radius = resolve_half_window(config.rolling_ball_radius.or(config.max_half_window), y.len())?;
            morph_opening(y, radius)
        }
        ContinuumMethod::Imor => {
            let radius = resolve_half_window(config.rolling_ball_radius.or(config.max_half_window), y.len())?;
            let max_iter = config.arpls_max_iter.clamp(1, 40);
            imor_impl(y, radius, max_iter, resolve_tol(config.arpls_tol))
        }
        ContinuumMethod::Fabc => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let scale = (default_snip_half_window(y.len()) / 4).clamp(2, 12);
            fabc_impl(y, lam, scale)
        }
        ContinuumMethod::Beads => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let r = if config.beads_asymmetry.is_finite() && config.beads_asymmetry >= 1.0 {
                config.beads_asymmetry
            } else {
                6.0
            };
            let max_iter = config.arpls_max_iter.clamp(1, 60);
            beads_impl(y, lam, r, max_iter, resolve_tol(config.arpls_tol))
        }
        ContinuumMethod::ShirleyStep => {
            let max_iter = config.arpls_max_iter.clamp(1, 30);
            shirley_step_impl(y, max_iter, resolve_tol(config.arpls_tol))
        }
    };

    if config.clamp_non_negative {
        for b in &mut baseline {
            *b = b.max(0.0);
        }
    }
    Ok(baseline)
}

/// Estimates and subtracts the continuum baseline from `y`, returning net peak counts.
///
/// When `config.clamp_non_negative` is `true`, negative net residuals are clamped to `0.0`.
///
/// # Errors
///
/// Propagates any validation error from [`estimate_continuum_baseline`].
pub fn subtract_continuum_baseline(
    y: &[f64],
    method: ContinuumMethod,
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    let base = estimate_continuum_baseline(y, method, config)?;
    let net = y
        .iter()
        .zip(base.iter())
        .map(|(&yi, &bi)| {
            let d = yi - bi;
            if config.clamp_non_negative {
                d.max(0.0)
            } else {
                d
            }
        })
        .collect();
    Ok(net)
}

/// Estimates an FWHM-adaptive `SNIP` continuum baseline using an explicit per-channel
/// `fwhm_channels` profile (in channels) derived from an instrument resolution curve.
///
/// # Errors
///
/// Returns [`ContinuumError`] if `y` is empty, non-finite, or `fwhm_channels.len() != y.len()`.
pub fn estimate_adaptive_snip_with_fwhm(
    y: &[f64],
    fwhm_channels: &[f64],
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    if y.is_empty() {
        return Err(ContinuumError::EmptySpectrum);
    }
    if y.iter().any(|v| !v.is_finite()) {
        return Err(ContinuumError::NonFiniteInput);
    }
    if fwhm_channels.len() != y.len() {
        return Err(ContinuumError::InvalidParameter(
            "fwhm_channels length must match spectrum length",
        ));
    }
    let mut base = adaptive_snip_impl(
        y,
        fwhm_channels,
        config.adaptive_snip_fwhm_mult,
        config.snip_lls_transform,
    );
    if config.clamp_non_negative {
        for b in &mut base {
            *b = b.max(0.0);
        }
    }
    Ok(base)
}

/// Hybrid measured-background + continuum estimation: subtracts `bg_scaled` from `fg`,
/// estimates a `method` continuum on the positive residual (isolating the source's own
/// Compton continuum), and returns `(total_baseline, net_photopeaks)`.
///
/// # Errors
///
/// Propagates validation errors from [`estimate_continuum_baseline`].
pub fn estimate_hybrid_baseline(
    fg: &[f64],
    bg_scaled: &[f64],
    method: ContinuumMethod,
    config: &ContinuumBaselineConfig,
) -> Result<(Vec<f64>, Vec<f64>), ContinuumError> {
    let n = fg.len().min(bg_scaled.len());
    if n == 0 {
        return Err(ContinuumError::EmptySpectrum);
    }
    let residual: Vec<f64> = (0..n).map(|i| (fg[i] - bg_scaled[i]).max(0.0)).collect();
    let cont = estimate_continuum_baseline(&residual, method, config)?;
    let mut total = Vec::with_capacity(n);
    let mut net = Vec::with_capacity(n);
    for i in 0..n {
        let tot = bg_scaled[i].max(0.0) + cont[i];
        total.push(tot);
        let d = fg[i] - tot;
        net.push(if config.clamp_non_negative { d.max(0.0) } else { d });
    }
    Ok((total, net))
}

fn resolve_half_window(explicit: Option<usize>, n: usize) -> Result<usize, ContinuumError> {
    match explicit {
        Some(0) => Err(ContinuumError::InvalidParameter("max_half_window must be >= 1")),
        Some(w) => Ok(w.min(((n.saturating_sub(1)) / 2).max(1))),
        None => Ok(default_snip_half_window(n)),
    }
}

fn resolve_lambda(explicit: Option<f64>, n: usize) -> Result<f64, ContinuumError> {
    match explicit {
        Some(l) if !l.is_finite() || l <= 0.0 => Err(ContinuumError::InvalidParameter(
            "arpls_lambda must be finite and > 0",
        )),
        Some(l) => Ok(l),
        None => Ok(default_arpls_lambda(n)),
    }
}

fn resolve_tol(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0 { tol } else { 1e-6 }
}

fn lls_forward(v: f64) -> f64 {
    (v.max(0.0) + 1.0).sqrt().ln_1p().ln_1p()
}

fn lls_inverse(v: f64) -> f64 {
    let e1 = v.exp_m1();
    let inner = e1.exp_m1().max(0.0);
    inner.mul_add(inner, -1.0).max(0.0)
}

fn adaptive_snip_impl(
    y: &[f64],
    fwhm_channels: &[f64],
    mult: f64,
    use_lls: bool,
) -> Vec<f64> {
    let n = y.len();
    let k = if mult.is_finite() && mult > 0.0 { mult } else { 1.5 };
    let max_valid = ((n - 1) / 2).max(1);
    let per_ch_max: Vec<usize> = fwhm_channels
        .iter()
        .map(|&fw| {
            let r = if fw.is_finite() && fw > 0.0 {
                (fw * k).round() as usize
            } else {
                2
            };
            r.clamp(1, max_valid)
        })
        .collect();
    let global_max = per_ch_max.iter().copied().max().unwrap_or(1);

    let mut work: Vec<f64> = if use_lls {
        y.iter().map(|&v| lls_forward(v)).collect()
    } else {
        y.to_vec()
    };
    let mut next = work.clone();

    for p in (1..=global_max).rev() {
        for i in 0..n {
            if p <= per_ch_max[i] && i >= p && i + p < n {
                let avg = 0.5 * (work[i - p] + work[i + p]);
                next[i] = work[i].min(avg);
            } else {
                next[i] = work[i];
            }
        }
        std::mem::swap(&mut work, &mut next);
    }

    if use_lls {
        work.into_iter().map(lls_inverse).collect()
    } else {
        work
    }
}

/// Solves `(diag(w) + D2^T diag(lam_d2) D2) z = w * y` in O(N) via symmetric banded Cholesky.
fn solve_whittaker_banded(y: &[f64], w: &[f64], lam_d2: &[f64]) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.to_vec();
    }
    let mut d0 = vec![0.0_f64; n];
    let mut d1 = vec![0.0_f64; n]; // A[i, i+1]
    let mut d2 = vec![0.0_f64; n]; // A[i, i+2]
    let mut rhs = vec![0.0_f64; n];

    for i in 0..n {
        d0[i] = w[i].max(1e-12);
        rhs[i] = w[i] * y[i];
    }
    for j in 0..(n - 2) {
        let l = lam_d2[j].max(0.0);
        // D2 row j has entries (+1, -2, +1) at (j, j+1, j+2)
        d0[j] += l;
        d0[j + 1] = 4.0f64.mul_add(l, d0[j + 1]);
        d0[j + 2] += l;
        d1[j] = 2.0f64.mul_add(-l, d1[j]);
        d1[j + 1] = 2.0f64.mul_add(-l, d1[j + 1]);
        d2[j] += l;
    }

    // Banded Cholesky: A = L L^T where L has bandwidth 2 (l0[i], l1[i]=L[i+1,i], l2[i]=L[i+2,i]).
    let mut l0 = vec![0.0_f64; n];
    let mut l1 = vec![0.0_f64; n];
    let mut l2 = vec![0.0_f64; n];

    for i in 0..n {
        let mut s = d0[i];
        if i >= 1 {
            s = l1[i - 1].mul_add(-l1[i - 1], s);
        }
        if i >= 2 {
            s = l2[i - 2].mul_add(-l2[i - 2], s);
        }
        let diag = s.max(1e-15).sqrt();
        l0[i] = diag;
        let inv = 1.0 / diag;
        if i + 1 < n {
            let mut s1 = d1[i];
            if i >= 1 {
                s1 = l1[i - 1].mul_add(-l2[i - 1], s1);
            }
            l1[i] = s1 * inv;
        }
        if i + 2 < n {
            l2[i] = d2[i] * inv;
        }
    }

    // Forward substitution: L u = rhs
    let mut u = vec![0.0_f64; n];
    for i in 0..n {
        let mut s = rhs[i];
        if i >= 1 {
            s = l1[i - 1].mul_add(-u[i - 1], s);
        }
        if i >= 2 {
            s = l2[i - 2].mul_add(-u[i - 2], s);
        }
        u[i] = s / l0[i];
    }

    // Back substitution: L^T z = u
    let mut z = vec![0.0_f64; n];
    for i in (0..n).rev() {
        let mut s = u[i];
        if i + 1 < n {
            s = l1[i].mul_add(-z[i + 1], s);
        }
        if i + 2 < n {
            s = l2[i].mul_add(-z[i + 2], s);
        }
        z[i] = s / l0[i];
    }
    z
}

fn aspls_impl(y: &[f64], lam: f64, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut w = vec![1.0_f64; n];
    let mut alpha = vec![1.0_f64; n.saturating_sub(2)];
    let mut z = y.to_vec();

    for _ in 0..max_iter {
        let lam_vec: Vec<f64> = alpha.iter().map(|&a| lam * a).collect();
        z = solve_whittaker_banded(y, &w, &lam_vec);

        let mut neg_sum = 0.0;
        let mut neg_sq = 0.0;
        let mut neg_cnt = 0usize;
        let mut max_abs_d = 1e-12_f64;
        for i in 0..n {
            let d = y[i] - z[i];
            max_abs_d = max_abs_d.max(d.abs());
            if d < 0.0 {
                neg_sum += d;
                neg_sq = d.mul_add(d, neg_sq);
                neg_cnt += 1;
            }
        }
        let std_neg = if neg_cnt > 1 {
            let mean = neg_sum / (neg_cnt as f64);
            mean.mul_add(-mean, neg_sq / (neg_cnt as f64)).max(1e-12).sqrt()
        } else {
            max_abs_d * 0.1
        };

        let mut w_new = Vec::with_capacity(n);
        let mut diff_sq = 0.0;
        let mut w_sq = 0.0;
        for i in 0..n {
            let d = y[i] - z[i];
            let wi = 1.0 / (1.0 + (2.0 * (d - std_neg) / std_neg).clamp(-40.0, 40.0).exp());
            diff_sq += (wi - w[i]).powi(2);
            w_sq += w[i].powi(2);
            w_new.push(wi);
        }
        // Adaptive per-channel smoothness: smaller penalty where residual varies sharply.
        for j in 0..alpha.len() {
            let d_abs = (y[j + 1] - z[j + 1]).abs();
            alpha[j] = (d_abs / max_abs_d).clamp(0.05, 1.0);
        }
        w = w_new;
        if (diff_sq / w_sq.max(1e-12)).sqrt() < tol {
            break;
        }
    }
    z
}

fn sliding_extrema(y: &[f64], radius: usize, is_min: bool) -> Vec<f64> {
    let n = y.len();
    if n == 0 || radius == 0 {
        return y.to_vec();
    }
    let mut deq: std::collections::VecDeque<usize> = std::collections::VecDeque::with_capacity(2 * radius + 2);
    let mut out = vec![0.0_f64; n];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = (i + radius).min(n - 1);
        let prev_hi = if i == 0 { 0 } else { (i - 1 + radius).min(n - 1) };
        let start_push = if i == 0 { 0 } else { prev_hi + 1 };
        for k in start_push..=hi {
            while let Some(&back) = deq.back() {
                if (is_min && y[back] >= y[k]) || (!is_min && y[back] <= y[k]) {
                    deq.pop_back();
                } else {
                    break;
                }
            }
            deq.push_back(k);
        }
        let lo = i.saturating_sub(radius);
        while let Some(&front) = deq.front() {
            if front < lo {
                deq.pop_front();
            } else {
                break;
            }
        }
        *slot = y[*deq.front().unwrap()];
    }
    out
}

fn morph_opening(y: &[f64], radius: usize) -> Vec<f64> {
    let eroded = sliding_extrema(y, radius, true);
    sliding_extrema(&eroded, radius, false)
}

fn imor_impl(y: &[f64], radius: usize, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut base = morph_opening(y, radius);
    let mut work = y.to_vec();
    for _ in 0..max_iter {
        for i in 0..n {
            work[i] = work[i].min(base[i]);
        }
        let opened = morph_opening(&work, radius);
        let mut diff_sq = 0.0;
        let mut norm_sq = 0.0;
        for i in 0..n {
            let next_b = 0.5 * (opened[i] + work[i]);
            diff_sq += (next_b - base[i]).powi(2);
            norm_sq += base[i].powi(2);
            base[i] = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12)).sqrt() < tol {
            break;
        }
    }
    base
}

fn fabc_impl(y: &[f64], lam: f64, scale: usize) -> Vec<f64> {
    let n = y.len();
    let z_sig = crate::bkg_compare::mariscotti_significance(y, scale, 2);
    // Classify channels with strong peak curvature (|Z| > 2.5 or Z > 2.0) as peak regions.
    let w: Vec<f64> = z_sig
        .iter()
        .map(|&zi| if zi > 2.0 || zi.abs() > 3.5 { 0.0 } else { 1.0 })
        .collect();
    let lam_vec = vec![lam; n.saturating_sub(2)];
    solve_whittaker_banded(y, &w, &lam_vec)
}

fn beads_impl(y: &[f64], lam: f64, asymmetry: f64, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut w = vec![1.0_f64; n];
    let lam_vec = vec![lam; n.saturating_sub(2)];
    let mut z = y.to_vec();
    let eps = y.iter().copied().fold(0.0_f64, f64::max).max(1.0) * 1e-4;

    for _ in 0..max_iter {
        let z_next = solve_whittaker_banded(y, &w, &lam_vec);
        let mut diff_sq = 0.0;
        let mut norm_sq = 0.0;
        for i in 0..n {
            diff_sq += (z_next[i] - z[i]).powi(2);
            norm_sq += z[i].powi(2);
            let r = y[i] - z_next[i];
            let abs_r = r.hypot(eps);
            // Asymmetric IRLS weight: penalize negative residuals `asymmetry`x more than positive peaks.
            w[i] = if r < 0.0 {
                asymmetry / abs_r
            } else {
                1.0 / (asymmetry * abs_r)
            };
        }
        z = z_next;
        if (diff_sq / norm_sq.max(1e-12)).sqrt() < tol {
            break;
        }
    }
    z
}

fn shirley_step_impl(y: &[f64], max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.to_vec();
    }
    // Endpoint levels estimated from small edge medians/means to suppress single-bin noise.
    let edge_w = (n / 32).clamp(1, 8);
    let y_left = y[..edge_w].iter().sum::<f64>() / (edge_w as f64);
    let y_right = y[(n - edge_w)..].iter().sum::<f64>() / (edge_w as f64);

    let mut bg = vec![y_right; n];
    for _ in 0..max_iter {
        let mut cum_above = vec![0.0_f64; n];
        let mut acc = 0.0;
        for i in (0..n).rev() {
            acc += (y[i] - bg[i]).max(0.0);
            cum_above[i] = acc;
        }
        let total = cum_above[0];
        if total <= 1e-12 {
            break;
        }
        let mut diff_sq = 0.0;
        let mut norm_sq = 0.0;
        for i in 0..n {
            let next_b = (y_left - y_right).mul_add(cum_above[i] / total, y_right);
            diff_sq += (next_b - bg[i]).powi(2);
            norm_sq += bg[i].powi(2);
            bg[i] = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12)).sqrt() < tol {
            break;
        }
    }
    bg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snip_and_arpls_ignore_photopeaks_and_recover_smooth_compton_continuum() {
        let n = 512_usize;
        let true_bg: Vec<f64> = (0..n)
            .map(|i| {
                let u = (i as f64) / (n as f64);
                220.0f64.mul_add((-2.4 * u).exp(), 18.0)
            })
            .collect();
        let spectrum: Vec<f64> = (0..n)
            .map(|i| {
                let x = i as f64;
                let p1 = 1_800.0 * (-0.5 * ((x - 140.0) / 3.2).powi(2)).exp();
                let p2 = 950.0 * (-0.5 * ((x - 310.0) / 4.5).powi(2)).exp();
                let p3 = 600.0 * (-0.5 * ((x - 324.0) / 4.5).powi(2)).exp();
                // Deterministic pseudo-Poisson jitter (+/- ~0.35 * sqrt(bg)) so negative-residual
                // noise estimation in arPLS sees realistic continuum fluctuations.
                let jitter = 0.35 * true_bg[i].sqrt() * ((i as f64) * 1.7).sin();
                (true_bg[i] + jitter + p1 + p2 + p3).max(0.0)
            })
            .collect();

        let cfg = ContinuumBaselineConfig::default();
        for method in [ContinuumMethod::Snip, ContinuumMethod::Arpls] {
            let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert_eq!(est.len(), n);
            assert!(est.iter().all(|&v| v.is_finite() && v >= 0.0));

            // Under the strong peak at ch 140, the continuum must stay near true_bg[140] (~132),
            // not get pulled up toward peak apex (~1932).
            let err_under_peak = (est[140] - true_bg[140]).abs();
            assert!(
                err_under_peak < 25.0,
                "{method} pulled toward peak at ch 140: est={}, true={}",
                est[140],
                true_bg[140]
            );

            // In peak-free continuum regions (ch 60 and ch 430), baseline tracks true_bg closely.
            assert!(
                (est[60] - true_bg[60]).abs() < 15.0,
                "{method} mismatch at ch 60: est={}, true={}",
                est[60],
                true_bg[60]
            );
            assert!(
                (est[430] - true_bg[430]).abs() < 8.0,
                "{method} mismatch at ch 430: est={}, true={}",
                est[430],
                true_bg[430]
            );

            let net = subtract_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert!(net[140] > 1_750.0);
            assert!(net[430] < 12.0);
        }

        // Verify exact Counts <-> CPS scale-equivariance of variance-stabilized arPLS.
        let live_time = 120.0_f64;
        let cps_spec: Vec<f64> = spectrum.iter().map(|&c| c / live_time).collect();
        let est_counts =
            estimate_continuum_baseline(&spectrum, ContinuumMethod::Arpls, &cfg).unwrap();
        let est_cps = estimate_continuum_baseline(&cps_spec, ContinuumMethod::Arpls, &cfg).unwrap();
        for (bc, br) in est_counts.iter().zip(est_cps.iter()) {
            assert!((bc / live_time - br).abs() < 1e-10);
        }
    }

    #[test]
    fn continuum_method_parsing_and_error_validation() {
        assert_eq!(
            ContinuumMethod::from_str("snip").unwrap(),
            ContinuumMethod::Snip
        );
        assert_eq!(
            ContinuumMethod::from_str("arPLS").unwrap(),
            ContinuumMethod::Arpls
        );
        assert_eq!(ContinuumMethod::Snip.to_string(), "SNIP");
        assert_eq!(ContinuumMethod::Arpls.to_string(), "arPLS");
        assert!(ContinuumMethod::from_str("unknown").is_err());

        let cfg = ContinuumBaselineConfig::default();
        assert_eq!(
            estimate_continuum_baseline(&[], ContinuumMethod::Snip, &cfg),
            Err(ContinuumError::EmptySpectrum)
        );
        assert_eq!(
            estimate_continuum_baseline(&[1.0, f64::NAN, 2.0], ContinuumMethod::Arpls, &cfg),
            Err(ContinuumError::NonFiniteInput)
        );
        assert_eq!(
            estimate_continuum_baseline(&[-3.0, 5.0], ContinuumMethod::Snip, &cfg).unwrap(),
            vec![0.0, 5.0]
        );
        assert!(
            estimate_continuum_baseline(
                &[1.0, 2.0, 3.0, 4.0],
                ContinuumMethod::Snip,
                &ContinuumBaselineConfig {
                    max_half_window: Some(0),
                    ..cfg
                }
            )
            .is_err()
        );
    }

    #[test]
    fn all_continuum_methods_and_hybrid_baseline_run_cleanly_on_synthetic_gamma_spectrum() {
        let n = 512_usize;
        let bg_room: Vec<f64> = (0..n)
            .map(|i| 40.0f64.mul_add((-((i as f64) / 250.0)).exp(), 8.0))
            .collect();
        let compton: Vec<f64> = (0..n)
            .map(|i| 160.0 * (-((i as f64) / 180.0)).exp())
            .collect();
        let spectrum: Vec<f64> = (0..n)
            .map(|i| {
                let x = i as f64;
                let p1 = 1_500.0 * (-0.5 * ((x - 150.0) / 3.5).powi(2)).exp();
                let p2 = 800.0 * (-0.5 * ((x - 320.0) / 5.0).powi(2)).exp();
                bg_room[i] + compton[i] + p1 + p2
            })
            .collect();

        let cfg = ContinuumBaselineConfig::default();
        for method in ContinuumMethod::ALL {
            assert_eq!(ContinuumMethod::from_str(method.as_str()).unwrap(), method);
            let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert_eq!(est.len(), n);
            assert!(
                est.iter().all(|v| v.is_finite() && *v >= 0.0),
                "{method} produced non-finite or negative value"
            );
            // Must stay well below the strong peak apex (~1600) at ch 150.
            assert!(
                est[150] < 450.0,
                "{method} pulled too high under peak at ch 150: {}",
                est[150]
            );
        }

        // Hybrid measured + SNIP isolates pure photopeaks above room + Compton continuum.
        let (total_bg, net) =
            estimate_hybrid_baseline(&spectrum, &bg_room, ContinuumMethod::Snip, &cfg).unwrap();
        assert_eq!(total_bg.len(), n);
        assert!(net[150] > 1_300.0, "hybrid net peak too low: {}", net[150]);
        assert!(net[450] < 20.0, "hybrid tail too high: {}", net[450]);

        // Explicit FWHM-adaptive SNIP API.
        let fwhm_ch: Vec<f64> = (0..n)
            .map(|i| 6.0f64.mul_add(((i as f64) / (n as f64)).sqrt(), 2.0))
            .collect();
        let adaptive = estimate_adaptive_snip_with_fwhm(&spectrum, &fwhm_ch, &cfg).unwrap();
        assert!(adaptive[150] < 350.0);
    }
}
