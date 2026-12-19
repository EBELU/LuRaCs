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
    /// Asymmetrically Reweighted Penalized Least Squares (`arPLS`, Baek et al. 2015).
    Arpls,
}

impl ContinuumMethod {
    /// Canonical string identifier (`"SNIP"` or `"arPLS"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Snip => "SNIP",
            Self::Arpls => "arPLS",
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
            "arpls" | "ar_pls" | "ar-pls" => Ok(Self::Arpls),
            _ => Err(ContinuumError::InvalidParameter(
                "unknown continuum method (expected 'snip' or 'arpls')",
            )),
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
    /// Second-difference Whittaker roughness penalty $\lambda > 0$ for `arPLS`
    /// (`None` auto-scales as $N^4$ with channel count).
    pub arpls_lambda: Option<f64>,
    /// Maximum reweighting iterations for `arPLS`.
    pub arpls_max_iter: usize,
    /// Relative weight-vector convergence tolerance for `arPLS`.
    pub arpls_tol: f64,
    /// Apply scale-equivariant Poisson square-root variance stabilization (`sqrt(y)` -> `z^2`)
    /// around `arPLS` so baseline noise is homoscedastic across low- and high-energy channels
    /// and `CPS` vs raw-count estimates remain scale-equivariant.
    pub arpls_variance_stabilize: bool,
    /// Clamp estimated continuum (and subtracted residuals) to `>= 0.0`.
    pub clamp_non_negative: bool,
}

impl Default for ContinuumBaselineConfig {
    fn default() -> Self {
        Self {
            max_half_window: None,
            snip_decreasing: true,
            snip_lls_transform: true,
            arpls_lambda: None,
            arpls_max_iter: 50,
            arpls_tol: 1e-6,
            arpls_variance_stabilize: true,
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
            let hw = match config.max_half_window {
                Some(0) => {
                    return Err(ContinuumError::InvalidParameter(
                        "max_half_window must be >= 1",
                    ));
                }
                Some(w) => w,
                None => default_snip_half_window(y.len()),
            };
            rslmfit::baseline::snip(
                y,
                hw,
                config.snip_decreasing,
                config.snip_lls_transform,
            )
            .map_err(|_| ContinuumError::InvalidParameter("rslmfit::baseline::snip failed"))?
        }
        ContinuumMethod::Arpls => {
            let lam = match config.arpls_lambda {
                Some(l) if !l.is_finite() || l <= 0.0 => {
                    return Err(ContinuumError::InvalidParameter(
                        "arpls_lambda must be finite and > 0",
                    ));
                }
                Some(l) => l,
                None => default_arpls_lambda(y.len()),
            };
            let max_iter = config.arpls_max_iter.max(1);
            let tol = if config.arpls_tol.is_finite() && config.arpls_tol > 0.0 {
                config.arpls_tol
            } else {
                1e-6
            };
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
}
