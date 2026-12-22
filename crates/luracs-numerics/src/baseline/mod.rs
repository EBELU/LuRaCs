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

mod config;
mod morphology;
mod penalized;
mod snip;
mod whittaker;

#[cfg(test)]
mod tests;

pub use config::{
    ArplsVarianceStabilization, ContinuumBaselineConfig, ContinuumError, ContinuumMethod,
    default_arpls_lambda, default_snip_half_window,
};

use config::{resolve_half_window, resolve_lambda, resolve_tol};
use morphology::{imor_impl, morph_opening};
use penalized::{aspls_impl, beads_impl, fabc_impl, shirley_step_impl};
use snip::{adaptive_snip_impl, estimate_default_adaptive_snip};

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
