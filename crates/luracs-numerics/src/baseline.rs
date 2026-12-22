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

mod arpls_variance_serde {
    use std::borrow::Borrow;

    use serde::{Deserialize as _, Deserializer, Serializer};

    use super::ArplsVarianceStabilization;

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<ArplsVarianceStabilization, D::Error>
    where
        D: Deserializer<'de>,
    {
        if bool::deserialize(deserializer)? {
            Ok(ArplsVarianceStabilization::PoissonSqrt)
        } else {
            Ok(ArplsVarianceStabilization::None)
        }
    }

    pub(super) fn serialize<S, V>(value: V, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Borrow<ArplsVarianceStabilization>,
    {
        serializer.serialize_bool(*value.borrow() == ArplsVarianceStabilization::PoissonSqrt)
    }
}

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Non-parametric continuum baseline estimation algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ContinuumMethod {
    /// FWHM-adaptive per-channel `SNIP` peak clipping (Morháč et al. 1997).
    AdaptiveSnip,
    /// Asymmetrically Reweighted Penalized Least Squares (`arPLS`, Baek et al. 2015).
    Arpls,
    /// Adaptive Smoothness Penalized Least Squares (`asPLS`, Zhang et al. 2020).
    Aspls,
    /// Baseline Estimation And Denoising with Sparsity (`BEADS`, Ning et al. 2014).
    Beads,
    /// Wavelet CWT peak-classified Whittaker baseline (`FABC`, Cobas et al. 2006).
    Fabc,
    /// Improved iterative morphological opening (`IMor`, Dai et al. 2018).
    Imor,
    /// 1D morphological opening / Rolling Ball baseline (Sternberg 1983; Kneen & Annegarn 1996).
    RollingBall,
    /// Global Compton / Shirley cumulative step continuum (Shirley 1972).
    ShirleyStep,
    /// Decreasing-window LLS-operator `SNIP` peak clipping (Ryan et al. 1988; Morháč et al. 1997).
    #[default]
    Snip,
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

/// Variance-stabilization transform applied before `arPLS` / `asPLS` smoothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ArplsVarianceStabilization {
    /// Run `arPLS` / `asPLS` directly on raw counts without square-root transformation.
    None,
    /// Apply `sqrt(y)` before smoothing so noise is homoscedastic, then square the baseline (`z^2`).
    #[default]
    PoissonSqrt,
}

/// Configuration parameters for [`estimate_continuum_baseline`] and [`subtract_continuum_baseline`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContinuumBaselineConfig {
    /// Multiplier applied to per-channel `FWHM` in [`ContinuumMethod::AdaptiveSnip`] (default `1.5`).
    pub adaptive_snip_fwhm_mult: f64,
    /// Second-difference Whittaker roughness penalty $\lambda > 0$ for `arPLS` / `asPLS` / `FABC` / `BEADS`
    /// (`None` auto-scales with channel count).
    pub arpls_lambda: Option<f64>,
    /// Maximum reweighting iterations for iterative penalized baselines (`arPLS`, `asPLS`, `IMor`, `BEADS`, `ShirleyStep`).
    pub arpls_max_iter: usize,
    /// Relative convergence tolerance for iterative baselines.
    pub arpls_tol: f64,
    /// Scale-equivariant Poisson square-root variance stabilization for `arPLS` / `asPLS`.
    #[serde(rename = "arpls_variance_stabilize", with = "arpls_variance_serde")]
    pub arpls_variance_stabilization: ArplsVarianceStabilization,
    /// Peak-asymmetry parameter $r \ge 1$ for [`ContinuumMethod::Beads`] (default `6.0`).
    pub beads_asymmetry: f64,
    /// Clamp estimated continuum (and subtracted residuals) to `>= 0.0`.
    pub clamp_non_negative: bool,
    /// Maximum `SNIP` clipping half-window in channels (`None` auto-scales with spectrum length).
    pub max_half_window: Option<usize>,
    /// Half-width radius in channels for [`ContinuumMethod::RollingBall`] and [`ContinuumMethod::Imor`]
    /// (`None` auto-scales like [`default_snip_half_window`]).
    pub rolling_ball_radius: Option<usize>,
    /// Apply decreasing window sweep $M \to 1$ in `SNIP` (Morháč et al. 1997).
    pub snip_decreasing: bool,
    /// Apply Log-Log-Square-root (`LLS`) dynamic-range compression in `SNIP` (Ryan et al. 1988).
    pub snip_lls_transform: bool,
}

impl Default for ContinuumBaselineConfig {
    fn default() -> Self {
        Self {
            adaptive_snip_fwhm_mult: 1.5_f64,
            arpls_lambda: None,
            arpls_max_iter: 50,
            arpls_tol: 1e-6_f64,
            arpls_variance_stabilization: ArplsVarianceStabilization::PoissonSqrt,
            beads_asymmetry: 6.0_f64,
            clamp_non_negative: true,
            max_half_window: None,
            rolling_ball_radius: None,
            snip_decreasing: true,
            snip_lls_transform: true,
        }
    }
}

/// Error returned by continuum baseline estimation routines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ContinuumError {
    /// Input spectrum slice is empty.
    #[error("spectrum cannot be empty")]
    EmptySpectrum,
    /// An algorithm hyperparameter was out of range.
    #[error("invalid continuum baseline parameter: {0}")]
    InvalidParameter(&'static str),
    /// Input spectrum contains `NaN` or `±Infinity`.
    #[error("spectrum contains non-finite values")]
    NonFiniteInput,
}

fn count_to_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

fn round_non_neg_usize(val: f64) -> usize {
    if val.is_nan() || val < 0.5_f64 {
        return 0_usize;
    }
    if val.is_infinite() {
        return usize::MAX;
    }
    let rounded = val.round();
    let bits = rounded.to_bits();
    let exp = ((bits >> 52_u32) & 0x7ff_u64).saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000f_ffff_ffff_ffff_u64) | (1_u64 << 52_u32);
    let int_val = if exp <= 52_u64 {
        mantissa >> 52_u64.saturating_sub(exp)
    } else {
        mantissa << exp.saturating_sub(52_u64)
    };
    usize::try_from(int_val).unwrap_or(usize::MAX)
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
    let max_valid = (n_channels.saturating_sub(1) / 2).max(1);
    (n_channels / 20).clamp(14, 128).min(max_valid)
}

/// Default `arPLS` Whittaker roughness penalty `lambda` for an `n_channels` MCA spectrum.
///
/// Scales quadratically with channel count (`4e3 * (N / 512)^2`, clamped to `[2e3, 2e7]`),
/// matching practical MCA binning across 256-channel scintillators through 16k-channel `HPGe` spectra.
#[must_use]
pub fn default_arpls_lambda(n_channels: usize) -> f64 {
    let ratio = count_to_f64(n_channels.max(16)) / 512.0_f64;
    (4_000.0_f64 * ratio.powi(2)).clamp(2_000.0_f64, 2e7_f64)
}

fn run_with_variance_stabilization<F>(
    y: &[f64],
    stabilization: ArplsVarianceStabilization,
    solver: F,
) -> Result<Vec<f64>, ContinuumError>
where
    F: FnOnce(&[f64]) -> Result<Vec<f64>, ContinuumError>,
{
    if stabilization == ArplsVarianceStabilization::PoissonSqrt
        && y.iter().all(|&val| val >= 0.0_f64)
    {
        let sqrt_y: Vec<f64> = y.iter().map(|&val| val.sqrt()).collect();
        let fitted = solver(&sqrt_y)?;
        Ok(fitted
            .into_iter()
            .map(|zi| zi.max(0.0_f64).powi(2))
            .collect())
    } else {
        solver(y)
    }
}

fn estimate_default_adaptive_snip(
    y: &[f64],
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    let hw_max = resolve_half_window(config.max_half_window, y.len())?;
    // Default sqrt(E) channel-width profile when no instrument resolution curve is supplied.
    let n_f = count_to_f64(y.len());
    let hw_f = count_to_f64(hw_max);
    let fwhm_ch: Vec<f64> = (0..y.len())
        .map(|idx| {
            let frac = (count_to_f64(idx.saturating_add(1)) / n_f).sqrt();
            (frac * hw_f).max(2.0_f64)
        })
        .collect();
    Ok(adaptive_snip_impl(
        y,
        &fwhm_ch,
        config.adaptive_snip_fwhm_mult,
        config.snip_lls_transform,
    ))
}

fn dispatch_continuum_method(
    y: &[f64],
    method: ContinuumMethod,
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    match method {
        ContinuumMethod::Snip => {
            let hw = resolve_half_window(config.max_half_window, y.len())?;
            rslmfit::baseline::snip(y, hw, config.snip_decreasing, config.snip_lls_transform)
                .map_or_else(
                    |_err| {
                        Err(ContinuumError::InvalidParameter(
                            "rslmfit::baseline::snip failed",
                        ))
                    },
                    Ok,
                )
        }
        ContinuumMethod::AdaptiveSnip => estimate_default_adaptive_snip(y, config),
        ContinuumMethod::Arpls => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let max_iter = config.arpls_max_iter.max(1);
            let tol = resolve_tol(config.arpls_tol);
            run_with_variance_stabilization(y, config.arpls_variance_stabilization, |signal| {
                rslmfit::baseline::arpls(signal, lam, max_iter, tol).map_or_else(
                    |_err| {
                        Err(ContinuumError::InvalidParameter(
                            "rslmfit::baseline::arpls failed",
                        ))
                    },
                    Ok,
                )
            })
        }
        ContinuumMethod::Aspls => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let max_iter = config.arpls_max_iter.max(1);
            let tol = resolve_tol(config.arpls_tol);
            run_with_variance_stabilization(y, config.arpls_variance_stabilization, |signal| {
                Ok(aspls_impl(signal, lam, max_iter, tol))
            })
        }
        ContinuumMethod::RollingBall => {
            let radius = resolve_half_window(
                config.rolling_ball_radius.or(config.max_half_window),
                y.len(),
            )?;
            Ok(morph_opening(y, radius))
        }
        ContinuumMethod::Imor => {
            let radius = resolve_half_window(
                config.rolling_ball_radius.or(config.max_half_window),
                y.len(),
            )?;
            let max_iter = config.arpls_max_iter.clamp(1, 40);
            Ok(imor_impl(
                y,
                radius,
                max_iter,
                resolve_tol(config.arpls_tol),
            ))
        }
        ContinuumMethod::Fabc => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let scale = (default_snip_half_window(y.len()) / 4).clamp(2, 12);
            Ok(fabc_impl(y, lam, scale))
        }
        ContinuumMethod::Beads => {
            let lam = resolve_lambda(config.arpls_lambda, y.len())?;
            let asymmetry =
                if config.beads_asymmetry.is_finite() && config.beads_asymmetry >= 1.0_f64 {
                    config.beads_asymmetry
                } else {
                    6.0_f64
                };
            let max_iter = config.arpls_max_iter.clamp(1, 60);
            Ok(beads_impl(
                y,
                lam,
                asymmetry,
                max_iter,
                resolve_tol(config.arpls_tol),
            ))
        }
        ContinuumMethod::ShirleyStep => {
            let max_iter = config.arpls_max_iter.clamp(1, 30);
            Ok(shirley_step_impl(
                y,
                max_iter,
                resolve_tol(config.arpls_tol),
            ))
        }
    }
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
    if y.iter().any(|val| !val.is_finite()) {
        return Err(ContinuumError::NonFiniteInput);
    }
    let mut baseline = if y.len() <= 2 {
        y.to_vec()
    } else {
        dispatch_continuum_method(y, method, config)?
    };
    if config.clamp_non_negative {
        for val in &mut baseline {
            *val = val.max(0.0_f64);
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
            let diff = yi - bi;
            if config.clamp_non_negative {
                diff.max(0.0_f64)
            } else {
                diff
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
    if y.iter().any(|val| !val.is_finite()) {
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
        for val in &mut base {
            *val = val.max(0.0_f64);
        }
    }
    Ok(base)
}

/// Hybrid measured-background plus continuum estimation returning `(total_baseline, net_photopeaks)`.
///
/// Subtracts `bg_scaled` from `fg`, estimates a `method` continuum on the positive residual
/// (isolating the source's own Compton continuum), and sums both components.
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
    let residual: Vec<f64> = fg
        .iter()
        .zip(bg_scaled.iter())
        .take(n)
        .map(|(&fg_val, &bg_val)| (fg_val - bg_val).max(0.0_f64))
        .collect();
    let cont = estimate_continuum_baseline(&residual, method, config)?;
    let mut total = Vec::with_capacity(n);
    let mut net = Vec::with_capacity(n);
    for ((&fg_val, &bg_val), &cont_val) in fg.iter().zip(bg_scaled.iter()).zip(cont.iter()).take(n)
    {
        let tot = bg_val.max(0.0_f64) + cont_val;
        total.push(tot);
        let diff = fg_val - tot;
        net.push(if config.clamp_non_negative {
            diff.max(0.0_f64)
        } else {
            diff
        });
    }
    Ok((total, net))
}

fn resolve_half_window(explicit: Option<usize>, n: usize) -> Result<usize, ContinuumError> {
    match explicit {
        Some(0) => Err(ContinuumError::InvalidParameter(
            "max_half_window must be >= 1",
        )),
        Some(hw) => Ok(hw.min((n.saturating_sub(1) / 2).max(1))),
        None => Ok(default_snip_half_window(n)),
    }
}

fn resolve_lambda(explicit: Option<f64>, n: usize) -> Result<f64, ContinuumError> {
    match explicit {
        Some(lam) if !lam.is_finite() || lam <= 0.0_f64 => Err(ContinuumError::InvalidParameter(
            "arpls_lambda must be finite and > 0",
        )),
        Some(lam) => Ok(lam),
        None => Ok(default_arpls_lambda(n)),
    }
}

fn resolve_tol(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0_f64 {
        tol
    } else {
        1e-6_f64
    }
}

fn lls_forward(val: f64) -> f64 {
    (val.max(0.0_f64) + 1.0_f64).sqrt().ln_1p().ln_1p()
}

fn lls_inverse(val: f64) -> f64 {
    let e1 = val.exp_m1();
    let inner = e1.exp_m1().max(0.0_f64);
    inner.mul_add(inner, -1.0_f64).max(0.0_f64)
}

fn adaptive_snip_impl(y: &[f64], fwhm_channels: &[f64], mult: f64, use_lls: bool) -> Vec<f64> {
    let n = y.len();
    let mult_k = if mult.is_finite() && mult > 0.0_f64 {
        mult
    } else {
        1.5_f64
    };
    let max_valid = (n.saturating_sub(1) / 2).max(1);
    let per_ch_max: Vec<usize> = fwhm_channels
        .iter()
        .map(|&fw| {
            let rad = if fw.is_finite() && fw > 0.0_f64 {
                round_non_neg_usize(fw * mult_k)
            } else {
                2_usize
            };
            rad.clamp(1, max_valid)
        })
        .collect();
    let global_max = per_ch_max.iter().copied().max().unwrap_or(1);

    let mut work: Vec<f64> = if use_lls {
        y.iter().map(|&val| lls_forward(val)).collect()
    } else {
        y.to_vec()
    };
    let mut next = work.clone();

    for half_w in (1..=global_max).rev() {
        for (idx, ((&cur, &ch_max), next_slot)) in work
            .iter()
            .zip(per_ch_max.iter())
            .zip(next.iter_mut())
            .enumerate()
        {
            if half_w <= ch_max
                && idx >= half_w
                && let (Some(&left), Some(&right)) = (
                    work.get(idx.saturating_sub(half_w)),
                    work.get(idx.saturating_add(half_w)),
                )
            {
                let avg = f64::midpoint(left, right);
                *next_slot = cur.min(avg);
                continue;
            }
            *next_slot = cur;
        }
        std::mem::swap(&mut work, &mut next);
    }

    if use_lls {
        work.into_iter().map(lls_inverse).collect()
    } else {
        work
    }
}

fn assemble_whittaker_system(
    y: &[f64],
    w: &[f64],
    lam_d2: &[f64],
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = y.len();
    let mut d0 = vec![0.0_f64; n];
    let mut d1 = vec![0.0_f64; n]; // A[i, i+1]
    let mut d2 = vec![0.0_f64; n]; // A[i, i+2]
    let mut rhs = vec![0.0_f64; n];

    for ((d0_slot, rhs_slot), (&y_val, &w_val)) in d0
        .iter_mut()
        .zip(rhs.iter_mut())
        .zip(y.iter().zip(w.iter()))
    {
        *d0_slot = w_val.max(1e-12_f64);
        *rhs_slot = w_val * y_val;
    }
    for (idx, &lam_val) in lam_d2.iter().take(n.saturating_sub(2)).enumerate() {
        let lam = lam_val.max(0.0_f64);
        // D2 row idx has entries (+1, -2, +1) at (idx, idx+1, idx+2)
        if let Some([d0_0, d0_1, d0_2]) = d0.get_mut(idx..idx.saturating_add(3)) {
            *d0_0 += lam;
            *d0_1 = 4.0_f64.mul_add(lam, *d0_1);
            *d0_2 += lam;
        }
        if let Some([d1_0, d1_1]) = d1.get_mut(idx..idx.saturating_add(2)) {
            *d1_0 = 2.0_f64.mul_add(-lam, *d1_0);
            *d1_1 = 2.0_f64.mul_add(-lam, *d1_1);
        }
        if let Some(d2_slot) = d2.get_mut(idx) {
            *d2_slot += lam;
        }
    }
    (d0, d1, d2, rhs)
}

fn factorize_banded_cholesky(d0: &[f64], d1: &[f64], d2: &[f64]) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = d0.len();
    let mut l0 = vec![0.0_f64; n];
    let mut l1 = vec![0.0_f64; n];
    let mut l2 = vec![0.0_f64; n];

    for idx in 0..n {
        let mut sum_diag = d0.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
            sum_diag = l1_prev.mul_add(-l1_prev, sum_diag);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = l2.get(prev2).copied().unwrap_or(0.0_f64);
            sum_diag = l2_prev.mul_add(-l2_prev, sum_diag);
        }
        let diag = sum_diag.max(1e-15_f64).sqrt();
        if let Some(slot) = l0.get_mut(idx) {
            *slot = diag;
        }
        let inv = 1.0_f64 / diag;
        if idx.saturating_add(1) < n {
            let mut sum_off = d1.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(prev) = idx.checked_sub(1) {
                let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
                let l2_prev = l2.get(prev).copied().unwrap_or(0.0_f64);
                sum_off = l1_prev.mul_add(-l2_prev, sum_off);
            }
            if let Some(slot) = l1.get_mut(idx) {
                *slot = sum_off * inv;
            }
        }
        if idx.saturating_add(2) < n {
            let d2_val = d2.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(slot) = l2.get_mut(idx) {
                *slot = d2_val * inv;
            }
        }
    }
    (l0, l1, l2)
}

fn backsolve_banded_cholesky(l0: &[f64], l1: &[f64], l2: &[f64], rhs: &[f64]) -> Vec<f64> {
    let n = rhs.len();
    // Forward substitution: L fwd = rhs
    let mut fwd = vec![0.0_f64; n];
    for idx in 0..n {
        let mut acc = rhs.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
            let fwd_prev = fwd.get(prev).copied().unwrap_or(0.0_f64);
            acc = l1_prev.mul_add(-fwd_prev, acc);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = l2.get(prev2).copied().unwrap_or(0.0_f64);
            let fwd_prev2 = fwd.get(prev2).copied().unwrap_or(0.0_f64);
            acc = l2_prev.mul_add(-fwd_prev2, acc);
        }
        let diag = l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = fwd.get_mut(idx) {
            *slot = acc / diag;
        }
    }

    // Back substitution: L^T sol = fwd
    let mut sol = vec![0.0_f64; n];
    for idx in (0..n).rev() {
        let mut acc = fwd.get(idx).copied().unwrap_or(0.0_f64);
        let next1 = idx.saturating_add(1);
        if next1 < n {
            let l1_cur = l1.get(idx).copied().unwrap_or(0.0_f64);
            let sol_1 = sol.get(next1).copied().unwrap_or(0.0_f64);
            acc = l1_cur.mul_add(-sol_1, acc);
        }
        let next2 = idx.saturating_add(2);
        if next2 < n {
            let l2_cur = l2.get(idx).copied().unwrap_or(0.0_f64);
            let sol_2 = sol.get(next2).copied().unwrap_or(0.0_f64);
            acc = l2_cur.mul_add(-sol_2, acc);
        }
        let diag = l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = sol.get_mut(idx) {
            *slot = acc / diag;
        }
    }
    sol
}

/// Solves `(diag(w) + D2^T diag(lam_d2) D2) z = w * y` in O(N) via symmetric banded Cholesky.
fn solve_whittaker_banded(y: &[f64], w: &[f64], lam_d2: &[f64]) -> Vec<f64> {
    if y.len() < 3 {
        return y.to_vec();
    }
    let (d0, d1, d2, rhs) = assemble_whittaker_system(y, w, lam_d2);
    let (l0, l1, l2) = factorize_banded_cholesky(&d0, &d1, &d2);
    backsolve_banded_cholesky(&l0, &l1, &l2, &rhs)
}

fn aspls_impl(y: &[f64], lam: f64, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut weights = vec![1.0_f64; n];
    let mut alpha = vec![1.0_f64; n.saturating_sub(2)];
    let mut fitted = y.to_vec();

    for _ in 0..max_iter {
        let lam_vec: Vec<f64> = alpha.iter().map(|&scale| lam * scale).collect();
        fitted = solve_whittaker_banded(y, &weights, &lam_vec);

        let mut neg_sum = 0.0_f64;
        let mut neg_sq = 0.0_f64;
        let mut neg_cnt = 0_usize;
        let mut max_abs_d = 1e-12_f64;
        for (&y_val, &z_val) in y.iter().zip(fitted.iter()) {
            let diff = y_val - z_val;
            max_abs_d = max_abs_d.max(diff.abs());
            if diff < 0.0_f64 {
                neg_sum += diff;
                neg_sq = diff.mul_add(diff, neg_sq);
                neg_cnt = neg_cnt.saturating_add(1);
            }
        }
        let std_neg = if neg_cnt > 1 {
            let cnt_f = count_to_f64(neg_cnt);
            let mean = neg_sum / cnt_f;
            mean.mul_add(-mean, neg_sq / cnt_f).max(1e-12_f64).sqrt()
        } else {
            max_abs_d * 0.1_f64
        };

        let mut w_new = Vec::with_capacity(n);
        let mut diff_sq = 0.0_f64;
        let mut w_sq = 0.0_f64;
        for ((&y_val, &z_val), &w_old) in y.iter().zip(fitted.iter()).zip(weights.iter()) {
            let diff = y_val - z_val;
            let wi = 1.0_f64
                / (1.0_f64
                    + (2.0_f64 * (diff - std_neg) / std_neg)
                        .clamp(-40.0_f64, 40.0_f64)
                        .exp());
            diff_sq += (wi - w_old).powi(2);
            w_sq += w_old.powi(2);
            w_new.push(wi);
        }
        // Adaptive per-channel smoothness: smaller penalty where residual varies sharply.
        for (alpha_slot, (&y_next, &z_next)) in alpha
            .iter_mut()
            .zip(y.iter().skip(1).zip(fitted.iter().skip(1)))
        {
            let d_abs = (y_next - z_next).abs();
            *alpha_slot = (d_abs / max_abs_d).clamp(0.05_f64, 1.0_f64);
        }
        weights = w_new;
        if (diff_sq / w_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    fitted
}

fn sliding_extrema(y: &[f64], radius: usize, is_min: bool) -> Vec<f64> {
    let n = y.len();
    if n == 0 || radius == 0 {
        return y.to_vec();
    }
    let cap = radius.saturating_mul(2).saturating_add(2);
    let mut deq: std::collections::VecDeque<usize> = std::collections::VecDeque::with_capacity(cap);
    let mut out = vec![0.0_f64; n];
    let last_idx = n.saturating_sub(1);
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = idx.saturating_add(radius).min(last_idx);
        let start_push = if idx == 0 {
            0_usize
        } else {
            let prev_hi = idx.saturating_sub(1).saturating_add(radius).min(last_idx);
            prev_hi.saturating_add(1)
        };
        for cand in start_push..=hi {
            let cand_val = y.get(cand).copied().unwrap_or(0.0_f64);
            while let Some(&back) = deq.back() {
                let back_val = y.get(back).copied().unwrap_or(0.0_f64);
                if (is_min && back_val >= cand_val) || (!is_min && back_val <= cand_val) {
                    deq.pop_back();
                } else {
                    break;
                }
            }
            deq.push_back(cand);
        }
        let lo = idx.saturating_sub(radius);
        while let Some(&front) = deq.front() {
            if front < lo {
                deq.pop_front();
            } else {
                break;
            }
        }
        if let Some(&front_idx) = deq.front()
            && let Some(&val) = y.get(front_idx)
        {
            *slot = val;
        }
    }
    out
}

fn morph_opening(y: &[f64], radius: usize) -> Vec<f64> {
    let eroded = sliding_extrema(y, radius, true);
    sliding_extrema(&eroded, radius, false)
}

fn imor_impl(y: &[f64], radius: usize, max_iter: usize, tol: f64) -> Vec<f64> {
    let mut base = morph_opening(y, radius);
    let mut work = y.to_vec();
    for _ in 0..max_iter {
        for (work_slot, &base_val) in work.iter_mut().zip(base.iter()) {
            *work_slot = work_slot.min(base_val);
        }
        let opened = morph_opening(&work, radius);
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for ((base_slot, &open_val), &work_val) in
            base.iter_mut().zip(opened.iter()).zip(work.iter())
        {
            let next_b = f64::midpoint(open_val, work_val);
            diff_sq += (next_b - *base_slot).powi(2);
            norm_sq += base_slot.powi(2);
            *base_slot = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    base
}

fn fabc_impl(y: &[f64], lam: f64, scale: usize) -> Vec<f64> {
    let n = y.len();
    let z_sig = crate::bkg_compare::mariscotti_significance(y, scale, 2);
    // Classify channels with strong peak curvature (|Z| > 3.5 or Z > 2.0) as peak regions.
    let weights: Vec<f64> = z_sig
        .iter()
        .map(|&zi| {
            if zi > 2.0_f64 || zi.abs() > 3.5_f64 {
                0.0_f64
            } else {
                1.0_f64
            }
        })
        .collect();
    let lam_vec = vec![lam; n.saturating_sub(2)];
    solve_whittaker_banded(y, &weights, &lam_vec)
}

fn beads_impl(y: &[f64], lam: f64, asymmetry: f64, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut weights = vec![1.0_f64; n];
    let lam_vec = vec![lam; n.saturating_sub(2)];
    let mut fitted = y.to_vec();
    let eps = y.iter().copied().fold(0.0_f64, f64::max).max(1.0_f64) * 1e-4_f64;

    for _ in 0..max_iter {
        let z_next = solve_whittaker_banded(y, &weights, &lam_vec);
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for (((&y_val, &z_new), &z_old), weight_slot) in y
            .iter()
            .zip(z_next.iter())
            .zip(fitted.iter())
            .zip(weights.iter_mut())
        {
            diff_sq += (z_new - z_old).powi(2);
            norm_sq += z_old.powi(2);
            let res = y_val - z_new;
            let abs_r = res.hypot(eps);
            // Asymmetric IRLS weight: penalize negative residuals `asymmetry`x more than positive peaks.
            *weight_slot = if res < 0.0_f64 {
                asymmetry / abs_r
            } else {
                1.0_f64 / (asymmetry * abs_r)
            };
        }
        fitted = z_next;
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    fitted
}

fn shirley_step_impl(y: &[f64], max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.to_vec();
    }
    // Endpoint levels estimated from small edge means to suppress single-bin noise.
    let edge_w = (n / 32).clamp(1, 8);
    let edge_w_f = count_to_f64(edge_w);
    let y_left = y.iter().take(edge_w).sum::<f64>() / edge_w_f;
    let y_right = y.iter().rev().take(edge_w).sum::<f64>() / edge_w_f;

    let mut bg = vec![y_right; n];
    for _ in 0..max_iter {
        let mut cum_above = vec![0.0_f64; n];
        let mut acc = 0.0_f64;
        for ((&y_val, &bg_val), cum_slot) in y
            .iter()
            .rev()
            .zip(bg.iter().rev())
            .zip(cum_above.iter_mut().rev())
        {
            acc += (y_val - bg_val).max(0.0_f64);
            *cum_slot = acc;
        }
        let total = cum_above.first().copied().unwrap_or(0.0_f64);
        if total <= 1e-12_f64 {
            break;
        }
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for (bg_slot, &cum_val) in bg.iter_mut().zip(cum_above.iter()) {
            let next_b = (y_left - y_right).mul_add(cum_val / total, y_right);
            diff_sq += (next_b - *bg_slot).powi(2);
            norm_sq += bg_slot.powi(2);
            *bg_slot = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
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
        let n_f = count_to_f64(n);
        let true_bg: Vec<f64> = (0..n)
            .map(|idx| {
                let frac = count_to_f64(idx) / n_f;
                220.0_f64.mul_add((-2.4_f64 * frac).exp(), 18.0_f64)
            })
            .collect();
        let spectrum: Vec<f64> = (0..n)
            .zip(true_bg.iter().copied())
            .map(|(idx, bg_val)| {
                let x_val = count_to_f64(idx);
                let p1 = 1_800.0_f64 * (-0.5_f64 * ((x_val - 140.0_f64) / 3.2_f64).powi(2)).exp();
                let p2 = 950.0_f64 * (-0.5_f64 * ((x_val - 310.0_f64) / 4.5_f64).powi(2)).exp();
                let p3 = 600.0_f64 * (-0.5_f64 * ((x_val - 324.0_f64) / 4.5_f64).powi(2)).exp();
                // Deterministic pseudo-Poisson jitter (+/- ~0.35 * sqrt(bg)) so negative-residual
                // noise estimation in arPLS sees realistic continuum fluctuations.
                let jitter = 0.35_f64 * bg_val.sqrt() * (x_val * 1.7_f64).sin();
                (bg_val + jitter + p1 + p2 + p3).max(0.0_f64)
            })
            .collect();

        let cfg = ContinuumBaselineConfig::default();
        for method in [ContinuumMethod::Snip, ContinuumMethod::Arpls] {
            let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert_eq!(est.len(), n);
            assert!(est.iter().all(|&val| val.is_finite() && val >= 0.0_f64));

            // Under the strong peak at ch 140, the continuum must stay near true_bg[140] (~132),
            // not get pulled up toward peak apex (~1932).
            let est140 = est.get(140).copied().unwrap();
            let true140 = true_bg.get(140).copied().unwrap();
            let err_under_peak = (est140 - true140).abs();
            assert!(
                err_under_peak < 25.0_f64,
                "{method} pulled toward peak at ch 140: est={est140}, true={true140}"
            );

            // In peak-free continuum regions (ch 60 and ch 430), baseline tracks true_bg closely.
            let est60 = est.get(60).copied().unwrap();
            let true60 = true_bg.get(60).copied().unwrap();
            assert!(
                (est60 - true60).abs() < 15.0_f64,
                "{method} mismatch at ch 60: est={est60}, true={true60}"
            );
            let est430 = est.get(430).copied().unwrap();
            let true430 = true_bg.get(430).copied().unwrap();
            assert!(
                (est430 - true430).abs() < 8.0_f64,
                "{method} mismatch at ch 430: est={est430}, true={true430}"
            );

            let net = subtract_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert!(net.get(140).copied().unwrap() > 1_750.0_f64);
            assert!(net.get(430).copied().unwrap() < 12.0_f64);
        }

        // Verify exact Counts <-> CPS scale-equivariance of variance-stabilized arPLS.
        let live_time = 120.0_f64;
        let cps_spec: Vec<f64> = spectrum.iter().map(|&cnt| cnt / live_time).collect();
        let est_counts =
            estimate_continuum_baseline(&spectrum, ContinuumMethod::Arpls, &cfg).unwrap();
        let est_cps = estimate_continuum_baseline(&cps_spec, ContinuumMethod::Arpls, &cfg).unwrap();
        for (bc, br) in est_counts.iter().zip(est_cps.iter()) {
            assert!((bc / live_time - br).abs() < 1e-10_f64);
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
        let _unknown_err = ContinuumMethod::from_str("unknown").unwrap_err();

        let cfg = ContinuumBaselineConfig::default();
        assert_eq!(
            estimate_continuum_baseline(&[], ContinuumMethod::Snip, &cfg),
            Err(ContinuumError::EmptySpectrum)
        );
        assert_eq!(
            estimate_continuum_baseline(
                &[1.0_f64, f64::NAN, 2.0_f64],
                ContinuumMethod::Arpls,
                &cfg
            ),
            Err(ContinuumError::NonFiniteInput)
        );
        assert_eq!(
            estimate_continuum_baseline(&[-3.0_f64, 5.0_f64], ContinuumMethod::Snip, &cfg).unwrap(),
            vec![0.0_f64, 5.0_f64]
        );
        let _window_err = estimate_continuum_baseline(
            &[1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64],
            ContinuumMethod::Snip,
            &ContinuumBaselineConfig {
                max_half_window: Some(0),
                ..cfg
            },
        )
        .unwrap_err();
    }

    #[test]
    fn all_continuum_methods_and_hybrid_baseline_run_cleanly_on_synthetic_gamma_spectrum() {
        let n = 512_usize;
        let n_f = count_to_f64(n);
        let bg_room: Vec<f64> = (0..n)
            .map(|idx| 40.0_f64.mul_add((-(count_to_f64(idx) / 250.0_f64)).exp(), 8.0_f64))
            .collect();
        let compton: Vec<f64> = (0..n)
            .map(|idx| 160.0_f64 * (-(count_to_f64(idx) / 180.0_f64)).exp())
            .collect();
        let spectrum: Vec<f64> = (0..n)
            .zip(bg_room.iter().copied().zip(compton.iter().copied()))
            .map(|(idx, (room_val, comp_val))| {
                let x_val = count_to_f64(idx);
                let p1 = 1_500.0_f64 * (-0.5_f64 * ((x_val - 150.0_f64) / 3.5_f64).powi(2)).exp();
                let p2 = 800.0_f64 * (-0.5_f64 * ((x_val - 320.0_f64) / 5.0_f64).powi(2)).exp();
                room_val + comp_val + p1 + p2
            })
            .collect();

        let cfg = ContinuumBaselineConfig::default();
        for method in ContinuumMethod::ALL {
            assert_eq!(ContinuumMethod::from_str(method.as_str()).unwrap(), method);
            let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
            assert_eq!(est.len(), n);
            assert!(
                est.iter().all(|val| val.is_finite() && *val >= 0.0_f64),
                "{method} produced non-finite or negative value"
            );
            // Must stay well below the strong peak apex (~1600) at ch 150.
            let est150 = est.get(150).copied().unwrap();
            assert!(
                est150 < 450.0_f64,
                "{method} pulled too high under peak at ch 150: {est150}"
            );
        }

        // Hybrid measured + SNIP isolates pure photopeaks above room + Compton continuum.
        let (total_bg, net) =
            estimate_hybrid_baseline(&spectrum, &bg_room, ContinuumMethod::Snip, &cfg).unwrap();
        assert_eq!(total_bg.len(), n);
        let net150 = net.get(150).copied().unwrap();
        let net450 = net.get(450).copied().unwrap();
        assert!(net150 > 1_300.0_f64, "hybrid net peak too low: {net150}");
        assert!(net450 < 20.0_f64, "hybrid tail too high: {net450}");

        // Explicit FWHM-adaptive SNIP API.
        let fwhm_ch: Vec<f64> = (0..n)
            .map(|idx| 6.0_f64.mul_add((count_to_f64(idx) / n_f).sqrt(), 2.0_f64))
            .collect();
        let adaptive = estimate_adaptive_snip_with_fwhm(&spectrum, &fwhm_ch, &cfg).unwrap();
        assert!(adaptive.get(150).copied().unwrap() < 350.0_f64);
    }

    #[test]
    fn continuum_baseline_config_preserves_legacy_arpls_variance_stabilize_json() {
        let json = serde_json::to_string(&ContinuumBaselineConfig::default()).unwrap();
        assert!(
            json.contains("\"arpls_variance_stabilize\":true"),
            "got {json}"
        );

        let legacy_false = r#"{
            "max_half_window": null,
            "snip_decreasing": true,
            "snip_lls_transform": true,
            "adaptive_snip_fwhm_mult": 1.5,
            "arpls_lambda": null,
            "arpls_max_iter": 50,
            "arpls_tol": 1e-6,
            "arpls_variance_stabilize": false,
            "rolling_ball_radius": null,
            "beads_asymmetry": 6.0,
            "clamp_non_negative": true
        }"#;
        let parsed: ContinuumBaselineConfig = serde_json::from_str(legacy_false).unwrap();
        assert_eq!(
            parsed.arpls_variance_stabilization,
            ArplsVarianceStabilization::None
        );
        let roundtrip = serde_json::to_string(&parsed).unwrap();
        assert!(
            roundtrip.contains("\"arpls_variance_stabilize\":false"),
            "got {roundtrip}"
        );
    }
}
