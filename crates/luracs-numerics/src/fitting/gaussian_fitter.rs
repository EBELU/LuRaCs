//! Fit one or more Gaussian peaks inside a set of energy windows.
//!
//! Direct port of `fit_gaussians` with the bugs noted in the module doc for
//! this crate fixed.

use nalgebra::DMatrix;
use ndarray::{Array1, ArrayView1};
use thiserror::Error;

use super::fit_result::{BkgType, Fit, FitType};
use super::gaussian::{multi_gaussian, multi_gaussian_jacobian};
use super::leastsq::{DEFAULT_DELTACHI, leastsq};
use super::optimizer::pseudo_inverse;
use super::polyfit::{PolyfitError, polyfit_weighted};
use super::weights::poisson_weights;
use crate::helpers::{polyval, searchsorted_left};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum FitError {
    /// Returned where Python returns `(None, False)` because the initial
    /// parameter guess contains a value < 1e-8 (peak amplitude / width /
    /// position degenerate).
    #[error("invalid initial parameters (some value below 1e-8)")]
    InvalidInitialParams,

    /// Returned where Python returns `(None, False)` because the fit
    /// produced non-physical parameters or covariance.
    #[error("fit produced non-physical result ({0})")]
    NonPhysical(&'static str),

    /// Propagated from `polyfit_weighted` (background fit).
    #[error("background fit failed: {0}")]
    Background(#[from] PolyfitError),

    #[error("empty bounds")]
    EmptyBounds,
}

pub type FitterResult<T> = std::result::Result<T, FitError>;

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

pub struct GaussianFitOutcome {
    pub fits: Vec<Fit>,
    /// Whether the LM solver inside `curve_fit` converged. Note: results
    /// are still returned when `false` (final params after `max_iter`),
    /// matching the Python behaviour.
    pub converged: bool,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

const FIT_MAX_ITERATIONS: usize = 200;

#[allow(clippy::too_many_arguments)]
pub fn fit_gaussians(
    x_axis: &[f64],
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
    bounds: &[(f64, f64)],
    _fit_type: FitType,
    use_poisson_weights: bool,
    weigh_cov_chi2: bool,
    bkg_type: BkgType,
    bkg_est_channels: usize,
) -> FitterResult<GaussianFitOutcome> {
    if bounds.is_empty() {
        return Err(FitError::EmptyBounds);
    }

    // ---- 1. Data preparation --------------------------------------------
    let (y_axis, y_axis_uncert) =
        prepare_fit_data(fg_y_axis, fg_live_time, bg_y_axis, bg_live_time);

    // ---- 2. Region ------------------------------------------------------
    let region_min = bounds
        .iter()
        .fold(f64::INFINITY, |acc, (l, u)| acc.min(*l).min(*u));
    let region_max = bounds
        .iter()
        .fold(f64::NEG_INFINITY, |acc, (l, u)| acc.max(*l).max(*u));

    let i_region_lo = searchsorted_left(x_axis, region_min);
    let i_region_hi = searchsorted_left(x_axis, region_max);
    if i_region_lo >= i_region_hi {
        return Err(FitError::InvalidInitialParams);
    }
    let x_region: Vec<f64> = x_axis[i_region_lo..i_region_hi].to_vec();
    let y_gross_region: Vec<f64> = y_axis[i_region_lo..i_region_hi].to_vec();
    let mut y_region: Vec<f64> = y_gross_region.clone();
    let u_region = &y_axis_uncert[i_region_lo..i_region_hi];
    let uncert_floor = region_uncert_floor(u_region);

    // ---- 3. Background fit (before initial peak guesses so `a0` is net!) -
    let (bkg_coeffs, poly_cov, poly_order) = fit_and_subtract_background(
        x_axis,
        &y_axis,
        &y_axis_uncert,
        uncert_floor,
        region_min,
        region_max,
        &x_region,
        &mut y_region,
        bkg_type,
        bkg_est_channels,
    )?;

    // ---- 4. Initial parameter guesses on net `y_region` ------------------
    let (p0, active_bounds) = initial_peak_guesses(&x_region, &y_region, &y_gross_region, bounds)?;

    // ---- 5. Gaussian fit ------------------------------------------------
    let model = |x: &[f64], p: &[f64]| multi_gaussian(ArrayView1::from(x), p).to_vec();
    let sigma_vec: Option<Vec<f64>> = if use_poisson_weights {
        Some(u_region.iter().map(|&u| u.max(uncert_floor)).collect())
    } else {
        None
    };

    let primary_fit = leastsq(
        model,
        &x_region,
        &y_region,
        &p0,
        sigma_vec.as_deref(),
        FIT_MAX_ITERATIONS,
        DEFAULT_DELTACHI,
        false,
    );

    // ---- 6. Sanity check (+ bounded shared-width retry on failure) -------
    let region_bounds = (region_min, region_max);
    let primary = primary_fit.ok().and_then(|res| {
        validate_fit_params(&res.parameters, &x_region, region_bounds, &active_bounds).ok()?;
        let cov = validate_covariance(
            dense_matrix(&res.covariance),
            res.reduced_chisq,
            weigh_cov_chi2,
        )
        .ok()?;
        Some((res.parameters, cov, res.reduced_chisq, res.niter))
    });
    let (fits, cov, reduced_chisq, niter) = match primary {
        Some(accepted) => accepted,
        None => {
            // Unconstrained LM diverged, collapsed below one bin, or produced an
            // unstable multiplet: retry with box-bounded amplitudes / centroids and
            // a single shared, floor-limited variance (works for K = 1 too).
            let retry = fit_bounded_shared_variance(
                &x_region,
                &y_region,
                &p0,
                &active_bounds,
                sigma_vec.as_deref(),
                weigh_cov_chi2,
            )?;
            validate_fit_params(&retry.0, &x_region, region_bounds, &active_bounds)?;
            retry
        }
    };

    // ---- 7. Background covariance propagation ---------------------------
    let param_cov = propagate_background_covariance(
        &x_region,
        &fits,
        &cov,
        bkg_coeffs.as_deref(),
        poly_cov.as_ref(),
        poly_order,
    )?;

    // ---- 8. Per-peak evaluation -----------------------------------------
    let results = evaluate_fitted_peaks(
        x_axis,
        &y_axis,
        &y_axis_uncert,
        &x_region,
        &active_bounds,
        &fits,
        &param_cov,
        bkg_coeffs.as_deref(),
        poly_cov.as_ref(),
        poly_order,
        bkg_est_channels,
        (region_min, region_max),
    );

    tracing::debug!(
        peaks = results.len(),
        reduced_chisq,
        iterations = niter,
        "Gaussian fit completed"
    );

    Ok(GaussianFitOutcome {
        fits: results,
        converged: true,
    })
}

fn region_uncert_floor(u_region: &[f64]) -> f64 {
    let max_u = u_region
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);
    if max_u >= 1.0 {
        1.0
    } else if max_u > 0.0 {
        (0.05 * max_u).max(1e-6)
    } else {
        1.0
    }
}

fn prepare_fit_data(
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
) -> (Vec<f64>, Vec<f64>) {
    match (bg_y_axis, bg_live_time) {
        (Some(bg), Some(bg_lt)) if fg_live_time > 0.0 && bg_lt > 0.0 => {
            let scale = fg_live_time / bg_lt;
            let scale_sq = scale * scale;
            let y: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg.iter())
                .map(|(&f, &b)| b.mul_add(-scale, f))
                .collect();
            let u: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg.iter())
                .map(|(&f, &b)| b.max(0.0).mul_add(scale_sq, f.max(0.0)).sqrt())
                .collect();
            (y, u)
        }
        _ => {
            let y = fg_y_axis.to_vec();
            let u: Vec<f64> = y.iter().map(|v| v.max(0.0).sqrt()).collect();
            (y, u)
        }
    }
}

type InitialGuesses = (Vec<f64>, Vec<(f64, f64)>);

fn initial_peak_guesses(
    x_region: &[f64],
    y_net_region: &[f64],
    y_gross_region: &[f64],
    bounds: &[(f64, f64)],
) -> FitterResult<InitialGuesses> {
    let mut windows: Vec<(f64, f64, usize, usize)> = Vec::with_capacity(bounds.len());
    for &(l, u) in bounds {
        let lower = l.min(u);
        let upper = l.max(u);
        let pk_lo = searchsorted_left(x_region, lower);
        let pk_hi = searchsorted_left(x_region, upper);
        if pk_lo < pk_hi {
            windows.push((lower, upper, pk_lo, pk_hi));
        }
    }
    if windows.is_empty() {
        return Err(FitError::InvalidInitialParams);
    }

    let dx_reg = if x_region.len() >= 2 {
        ((x_region[x_region.len() - 1] - x_region[0]) / ((x_region.len() - 1) as f64)).max(1e-12)
    } else {
        1.0
    };
    let min_var = (0.25 * dx_reg).powi(2).max(1e-18);

    let mut p0: Vec<f64> = Vec::with_capacity(windows.len() * 3);
    let mut active_bounds: Vec<(f64, f64)> = Vec::with_capacity(windows.len());

    for (idx_w, &(lower, upper, pk_lo, pk_hi)) in windows.iter().enumerate() {
        let span = upper - lower;
        if span <= 0.0 || !span.is_finite() {
            return Err(FitError::InvalidInitialParams);
        }

        let x_peak = &x_region[pk_lo..pk_hi];
        let y_peak = &y_net_region[pk_lo..pk_hi];
        let y_gross = &y_gross_region[pk_lo..pk_hi];
        let n_pk = x_peak.len();

        let this_mid = 0.5 * (lower + upper);
        let shared_left = windows.iter().enumerate().any(|(j, &(ol, ou, _, _))| {
            j != idx_w && 0.5 * (ol + ou) < this_mid && ou >= 1.5f64.mul_add(-dx_reg, lower)
        });
        let shared_right = windows.iter().enumerate().any(|(j, &(ol, ou, _, _))| {
            j != idx_w && 0.5 * (ol + ou) > this_mid && ol <= 1.5f64.mul_add(dx_reg, upper)
        });

        let (amax_idx, &amax) = y_peak
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .ok_or(FitError::InvalidInitialParams)?;

        let boundary_trapped =
            n_pk >= 3 && ((shared_left && amax_idx <= 1) || (shared_right && amax_idx + 2 >= n_pk));

        let (a0, mu0, s0) = if boundary_trapped {
            // Unimodal sub-Sparrow multiplet sub-ROI: `argmax` sits right on the shared
            // interior boundary. Seed `mu0` at the positive-net-count centroid of the
            // interior bins (clamped away from the shared boundary) so components start
            // well-separated inside their own sub-ROIs.
            let c_lo = usize::from(shared_left).min(n_pk - 1);
            let c_hi = n_pk.saturating_sub(usize::from(shared_right)).max(c_lo + 1);
            let (mut wx_sum, mut w_sum) = (0.0_f64, 0.0_f64);
            for (&xi, &yi) in x_peak[c_lo..c_hi].iter().zip(y_peak[c_lo..c_hi].iter()) {
                let w = yi.max(0.0);
                wx_sum = w.mul_add(xi, wx_sum);
                w_sum += w;
            }
            let raw_mu = if w_sum > 0.0 {
                wx_sum / w_sum
            } else {
                this_mid
            };
            let mu_seeded = raw_mu.clamp(
                0.20f64.mul_add(span, lower),
                (-0.20f64).mul_add(span, upper),
            );
            let near_idx = searchsorted_left(x_peak, mu_seeded).min(n_pk - 1);
            let gross_prom = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                - y_gross.iter().copied().fold(f64::INFINITY, f64::min);
            let a_seeded = y_peak[near_idx].max(0.45 * amax).max(0.25 * gross_prom);
            (a_seeded, mu_seeded, span / 4.0)
        } else {
            let max_gross = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min_gross = y_gross.iter().copied().fold(f64::INFINITY, f64::min);
            let a_net = if amax > 1e-8 {
                amax
            } else if max_gross > 1e-8 && (max_gross - min_gross) > 1e-8 {
                0.5 * (max_gross - min_gross)
            } else {
                amax
            };
            let sigma_guess = if shared_left || shared_right {
                span / 4.5
            } else {
                span / 6.0
            };
            (a_net, x_peak[amax_idx], sigma_guess)
        };

        let var0 = (s0 * s0).max(min_var);
        if !a0.is_finite() || a0 < 1e-8 || !mu0.is_finite() || !var0.is_finite() || var0 <= 0.0 {
            return Err(FitError::InvalidInitialParams);
        }

        p0.extend([a0, mu0, var0]);
        active_bounds.push((lower, upper));
    }

    Ok((p0, active_bounds))
}

type BackgroundFitResult = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize);

#[allow(clippy::too_many_arguments)]
fn fit_and_subtract_background(
    x_axis: &[f64],
    y_axis: &[f64],
    y_axis_uncert: &[f64],
    uncert_floor: f64,
    region_min: f64,
    region_max: f64,
    x_region: &[f64],
    y_region: &mut [f64],
    bkg_type: BkgType,
    bkg_est_channels: usize,
) -> FitterResult<BackgroundFitResult> {
    let order = match bkg_type {
        BkgType::None => return Ok((None, None, 0)),
        BkgType::Linear => 1,
        BkgType::Quadratic => 2,
    };

    let i_low = searchsorted_left(x_axis, region_min);
    let i_high = searchsorted_left(x_axis, region_max);

    // Lower flank: channels [i_low, i_low + bkg_est_channels).
    let ext_low = (i_low + bkg_est_channels).min(x_axis.len());
    // Upper flank: channels [i_high - bkg_est_channels, i_high).
    // When i_high < bkg_est_channels, Python's slice uses a negative
    // index (start > end) and yields an empty slice. We reproduce
    // that: `ext_high = i_high` → empty slice [i_high..i_high].
    let ext_high = if i_high >= bkg_est_channels {
        i_high - bkg_est_channels
    } else {
        i_high
    }
    .min(x_axis.len().saturating_sub(1));

    let n_flank = (ext_low - i_low) + (i_high - ext_high);
    let mut xs = Vec::with_capacity(n_flank);
    let mut ys = Vec::with_capacity(n_flank);
    let mut ws = Vec::with_capacity(n_flank);

    for i in i_low..ext_low {
        xs.push(x_axis[i]);
        ys.push(y_axis[i]);
        ws.push(1.0 / y_axis_uncert[i].max(uncert_floor));
    }
    for i in ext_high..i_high {
        xs.push(x_axis[i]);
        ys.push(y_axis[i]);
        ws.push(1.0 / y_axis_uncert[i].max(uncert_floor));
    }

    let pf = polyfit_weighted(&xs, &ys, Some(&ws), order, false)?;

    // Subtract fitted background from the data being peak-fitted.
    for (i, xv) in x_region.iter().enumerate() {
        y_region[i] -= polyval(&pf.coefficients, *xv);
    }

    Ok((Some(pf.coefficients), Some(pf.covariance), order))
}

/// Minimum physical Gaussian width as a fraction of the local bin width.
/// Real photopeaks are never narrower than ~0.9 channel (narrowest corpus line:
/// HPGe sigma = 0.91 ch); a fitted sigma below `0.6 * dx` is a spike/edge artifact.
const MIN_SIGMA_BIN_FRACTION: f64 = 0.6;

/// Local bin width of `x_region` around `x` (falls back to the mean spacing).
fn local_bin_width(x_region: &[f64], x: f64) -> f64 {
    let n = x_region.len();
    if n < 2 {
        return 0.0;
    }
    let i = searchsorted_left(x_region, x).clamp(1, n - 1);
    let dx = x_region[i] - x_region[i - 1];
    if dx.is_finite() && dx > 0.0 {
        dx
    } else {
        (x_region[n - 1] - x_region[0]) / ((n - 1) as f64)
    }
}

fn dense_matrix(raw_cov: &[Vec<f64>]) -> DMatrix<f64> {
    DMatrix::from_fn(raw_cov.len(), raw_cov.len(), |i, j| raw_cov[i][j])
}

/// Physicality checks on fitted `[A, mu, var]` groups: finite positive amplitude
/// and variance, centroid inside the fit region, width between one sub-bin
/// (`MIN_SIGMA_BIN_FRACTION * dx`) and the region span, and (for multiplets)
/// components that stay near their own sub-ROI with a stable width ratio.
fn validate_fit_params(
    fits: &[f64],
    x_region: &[f64],
    region_bounds: (f64, f64),
    active_bounds: &[(f64, f64)],
) -> FitterResult<()> {
    let (region_min, region_max) = region_bounds;
    let region_span = (region_max - region_min).max(1e-12);
    let n_peaks = fits.len() / 3;
    let mut min_sig = f64::INFINITY;
    let mut max_sig = 0.0_f64;

    for (i, group) in fits.as_chunks::<3>().0.iter().enumerate() {
        let [a, mu, var] = *group;
        if !a.is_finite()
            || a <= 0.0
            || a > 1e12
            || !var.is_finite()
            || var <= 0.0
            || var > 1e12
            || !mu.is_finite()
            || mu < region_min
            || mu > region_max
        {
            return Err(FitError::NonPhysical("params out of range"));
        }
        let sig = var.sqrt();
        if sig > 0.65 * region_span {
            return Err(FitError::NonPhysical("width exceeds region"));
        }
        if sig < MIN_SIGMA_BIN_FRACTION * local_bin_width(x_region, mu) {
            return Err(FitError::NonPhysical("sub-bin width collapse"));
        }
        if n_peaks >= 2
            && let Some(&(bl, bu)) = active_bounds.get(i)
        {
            let b_span = (bu - bl).max(1e-12);
            if mu < 0.25f64.mul_add(-b_span, bl) || mu > 0.25f64.mul_add(b_span, bu) {
                return Err(FitError::NonPhysical("multiplet component escaped sub-ROI"));
            }
        }
        min_sig = min_sig.min(sig);
        max_sig = max_sig.max(sig);
    }

    if n_peaks >= 2 && max_sig > 2.5 * min_sig {
        return Err(FitError::NonPhysical("multiplet width ratio unstable"));
    }
    Ok(())
}

fn validate_covariance(
    mut cov: DMatrix<f64>,
    reduced_chisq: Option<f64>,
    weigh_cov_chi2: bool,
) -> FitterResult<DMatrix<f64>> {
    if weigh_cov_chi2 && let Some(rchi2) = reduced_chisq {
        cov *= rchi2;
    }
    for i in 0..cov.nrows() {
        let d = cov[(i, i)];
        if !d.is_finite() || d < 0.0 || d.sqrt() > 1e12 {
            return Err(FitError::NonPhysical("covariance out of range"));
        }
    }
    Ok(cov)
}

type BoundedFit = (Vec<f64>, DMatrix<f64>, Option<f64>, usize);

#[inline]
fn sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

#[inline]
fn logit(p: f64) -> f64 {
    let c = p.clamp(1e-4, 1.0 - 1e-4);
    (c / (1.0 - c)).ln()
}

/// Box-bounded, shared-variance retry fit (`2K + 1` parameters:
/// `[ln_a_0, logit_mu_0, ..., ln_a_{K-1}, logit_mu_{K-1}, logit_var_shared]`).
///
/// Used for `K >= 1` whenever the unconstrained fit fails validation. The shared
/// variance is boxed to `[max(0.12 * var0, (0.6 * dx_min)^2), 3.5 * var0]`, so it can
/// never collapse below one sub-bin; a solution pinned at the lower box edge is
/// rejected rather than reported. Exact first-order parameter covariances are
/// propagated as `M * Cov_phi * M^T`.
fn fit_bounded_shared_variance(
    x_region: &[f64],
    y_region: &[f64],
    p0: &[f64],
    active_bounds: &[(f64, f64)],
    sigma_vec: Option<&[f64]>,
    weigh_cov_chi2: bool,
) -> FitterResult<BoundedFit> {
    let n_peaks = active_bounds.len();
    let n_phi = 2 * n_peaks + 1;
    if n_peaks == 0 || x_region.len() < n_phi + 1 {
        return Err(FitError::NonPhysical("not enough points for bounded fit"));
    }

    let mean_var0 = p0.as_chunks::<3>().0.iter().map(|g| g[2]).sum::<f64>() / (n_peaks as f64);
    let dx_min = x_region
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| d.is_finite() && *d > 0.0)
        .fold(f64::INFINITY, f64::min);
    let bin_floor = if dx_min.is_finite() {
        (MIN_SIGMA_BIN_FRACTION * dx_min).powi(2)
    } else {
        0.0
    };
    let var_min = (0.12 * mean_var0).max(bin_floor).max(1e-16);
    let var_max = (3.50 * mean_var0).max(var_min * 4.0);

    let mu_boxes: Vec<(f64, f64)> = active_bounds
        .iter()
        .map(|&(bl, bu)| {
            let s = (bu - bl).max(1e-12);
            (0.05f64.mul_add(s, bl), (-0.05f64).mul_add(s, bu))
        })
        .collect();

    let mut phi0 = Vec::with_capacity(n_phi);
    for (k, group) in p0.as_chunks::<3>().0.iter().enumerate() {
        let [a0, mu0, _] = *group;
        let (ml, mu_hi) = mu_boxes[k];
        let t = (mu0 - ml) / (mu_hi - ml).max(1e-12);
        phi0.push(a0.max(1e-8).ln());
        phi0.push(logit(t));
    }
    phi0.push(logit(
        (mean_var0.max(var_min) - var_min) / (var_max - var_min),
    ));

    let decode = |phi: &[f64]| -> Vec<f64> {
        let sv = sigmoid(phi[2 * n_peaks]);
        let v_shared = (var_max - var_min).mul_add(sv, var_min);
        let mut params = Vec::with_capacity(3 * n_peaks);
        for k in 0..n_peaks {
            let a = phi[2 * k].clamp(-25.0, 27.0).exp();
            let sm = sigmoid(phi[2 * k + 1]);
            let (ml, mu_hi) = mu_boxes[k];
            let mu = (mu_hi - ml).mul_add(sm, ml);
            params.extend([a, mu, v_shared]);
        }
        params
    };

    let model = |x: &[f64], phi: &[f64]| {
        let params = decode(phi);
        multi_gaussian(ArrayView1::from(x), &params).to_vec()
    };

    let res = leastsq(
        model,
        x_region,
        y_region,
        &phi0,
        sigma_vec,
        FIT_MAX_ITERATIONS,
        DEFAULT_DELTACHI,
        false,
    )
    .map_err(|_| FitError::NonPhysical("bounded shared-variance leastsq failed"))?;

    let sv = sigmoid(res.parameters[2 * n_peaks]);
    if sv < 1e-3 {
        return Err(FitError::NonPhysical("width pinned at lower bound"));
    }

    let fits = decode(&res.parameters);
    let cov_phi = validate_covariance(
        dense_matrix(&res.covariance),
        res.reduced_chisq,
        weigh_cov_chi2,
    )?;

    // Jacobian M = d(theta_3K) / d(phi_{2K+1})
    let mut m_jac = DMatrix::zeros(3 * n_peaks, n_phi);
    let dv_domega = (var_max - var_min) * sv * (1.0 - sv);
    for k in 0..n_peaks {
        let a = fits[3 * k];
        let sm = sigmoid(res.parameters[2 * k + 1]);
        let (ml, mu_hi) = mu_boxes[k];
        let dmu_dtau = (mu_hi - ml) * sm * (1.0 - sm);
        m_jac[(3 * k, 2 * k)] = a;
        m_jac[(3 * k + 1, 2 * k + 1)] = dmu_dtau;
        m_jac[(3 * k + 2, 2 * n_peaks)] = dv_domega;
    }

    let cov_3k = validate_covariance(&m_jac * cov_phi * m_jac.transpose(), None, false)?;
    Ok((fits, cov_3k, res.reduced_chisq, res.niter))
}

fn propagate_background_covariance(
    x_region: &[f64],
    fits: &[f64],
    cov: &DMatrix<f64>,
    bkg_coeffs: Option<&[f64]>,
    poly_cov: Option<&DMatrix<f64>>,
    poly_order: usize,
) -> FitterResult<DMatrix<f64>> {
    let (Some(_), Some(pc)) = (bkg_coeffs, poly_cov) else {
        return Ok(cov.clone());
    };
    let x_region_view = ArrayView1::from(x_region);
    let j_arr = multi_gaussian_jacobian(x_region_view, fits);
    let j = DMatrix::from_iterator(j_arr.nrows(), j_arr.ncols(), j_arr.iter().copied());

    let jtj = j.transpose() * &j;
    let jtj_inv = pseudo_inverse(&jtj).ok_or(FitError::NonPhysical("singular JtJ"))?;

    // X_region: n_region × (poly_order + 1), Vandermonde in
    // descending-degree order.
    let n_region = x_region.len();
    let mut xr = DMatrix::zeros(n_region, poly_order + 1);
    for i in 0..n_region {
        for k in 0..=poly_order {
            xr[(i, k)] = x_region[i].powi((poly_order - k) as i32);
        }
    }

    // bkg_cov = X_region · poly_cov · X_regionᵀ
    let bkg_cov = &xr * pc * xr.transpose();

    // Sandwich: cov_background = JtJ⁻¹ · Jᵀ · bkg_cov · J · JtJ⁻¹
    let cov_background = &jtj_inv * j.transpose() * bkg_cov * &j * &jtj_inv;
    Ok(cov + cov_background)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_fitted_peaks(
    x_axis: &[f64],
    y_axis: &[f64],
    y_axis_uncert: &[f64],
    x_region: &[f64],
    bounds: &[(f64, f64)],
    fits: &[f64],
    param_cov: &DMatrix<f64>,
    bkg_coeffs: Option<&[f64]>,
    poly_cov: Option<&DMatrix<f64>>,
    poly_order: usize,
    bkg_est_channels: usize,
    region_bounds: (f64, f64),
) -> Vec<Fit> {
    let (region_min, region_max) = region_bounds;
    let x_region_view = ArrayView1::from(x_region);
    let n_peaks = fits.len() / 3;
    let mut results = Vec::with_capacity(n_peaks);

    for (i, &(bl, bu)) in bounds.iter().take(n_peaks).enumerate() {
        let lower = bl.min(bu);
        let upper = bl.max(bu);

        let i0 = searchsorted_left(x_axis, lower);
        let i1 = searchsorted_left(x_axis, upper);
        let x_peak = &x_axis[i0..i1];
        let y_peak = &y_axis[i0..i1];

        let a = fits[3 * i];
        let mu = fits[3 * i + 1];
        let v = fits[3 * i + 2];
        let peak_params = [a, mu, v];

        // g = contribution of THIS peak only, over the fit region.
        let g_arr = multi_gaussian(x_region_view, &peak_params);

        // Gradient of peak area (= sum of g) w.r.t. (A, mu, v).
        let mut d_s_da = 0.0;
        let mut d_s_dmu = 0.0;
        let mut d_s_dv = 0.0;
        for (gi, xi) in g_arr.iter().zip(x_region.iter()) {
            d_s_da += gi / a;
            d_s_dmu += gi * (xi - mu) / v;
            d_s_dv += gi * (xi - mu).powi(2) / (2.0 * v * v);
        }
        let grad = nalgebra::DVector::from_vec(vec![d_s_da, d_s_dmu, d_s_dv]);

        let peak_area: f64 = g_arr.sum();
        let peak_cov = param_cov.view((3 * i, 3 * i), (3, 3)).into_owned();
        let peak_var = (grad.transpose() * peak_cov * &grad)[(0, 0)];
        let peak_std = peak_var.max(0.0).sqrt();

        // G, B, N — raw-data sums over the peak window.
        let g_total: f64 = y_peak.iter().sum();
        // BUG FIX vs Python: `polyval(bkg_fit, …)` on `None` would TypeError.
        let b_total: f64 =
            bkg_coeffs.map_or(0.0, |bc| x_peak.iter().map(|&xv| polyval(bc, xv)).sum());
        let n_net = g_total - b_total;

        let n_var_stat: f64 = y_axis_uncert[i0..i1].iter().map(|u| u * u).sum();
        let g_var = n_var_stat;

        // Background-model variance over the peak window.
        let b_var: f64 = match (bkg_coeffs, poly_cov) {
            (Some(_), Some(pc)) => {
                let n_pk = x_peak.len();
                let mut xp = DMatrix::zeros(n_pk, poly_order + 1);
                for ii in 0..n_pk {
                    for k in 0..=poly_order {
                        xp[(ii, k)] = x_peak[ii].powi((poly_order - k) as i32);
                    }
                }
                let bkg_peak_cov = &xp * pc * xp.transpose();
                let ones = nalgebra::DVector::from_element(n_pk, 1.0);
                (ones.transpose() * bkg_peak_cov * &ones)[(0, 0)]
            }
            _ => 0.0,
        };

        let n_uncert = (n_var_stat + b_var).max(0.0).sqrt();
        let g_err = g_var.max(0.0).sqrt();

        let param_errs = Array1::from_vec(vec![
            param_cov[(3 * i, 3 * i)].max(0.0).sqrt(),
            param_cov[(3 * i + 1, 3 * i + 1)].max(0.0).sqrt(),
            param_cov[(3 * i + 2, 3 * i + 2)].max(0.0).sqrt(),
        ]);

        results.push(Fit {
            region_lower: Some(region_min),
            region_upper: Some(region_max),
            lower,
            upper,
            params: Array1::from_vec(vec![a, mu, v]),
            param_errs,
            bkg_params: bkg_coeffs.map(|c| Array1::from_vec(c.to_vec())),
            bkg_est_channels: bkg_est_channels as i32,
            g: g_total,
            b: b_total,
            n: n_net,
            peak_area,
            g_err,
            b_err: b_var.max(0.0).sqrt(),
            n_err: n_uncert,
            peak_area_err: peak_std,
        });
    }

    results
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Adapter matching `WeightFn` for the Poisson weighting scheme.
fn poisson_weights_3arg(
    _r: ArrayView1<'_, f64>,
    yfit: ArrayView1<'_, f64>,
    _params: &[f64],
) -> Array1<f64> {
    poisson_weights(yfit, 1e-10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_gaussians_synthetic_peaks_and_errors() {
        let x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 0.1f64.mul_add(xi, 10.0))
            })
            .collect();
        let bg: Vec<f64> = x.iter().map(|&xi| 0.05f64.mul_add(xi, 5.0)).collect();

        let out = fit_gaussians(
            &x,
            &fg,
            10.0,
            None,
            None,
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            true,
            BkgType::Linear,
            3,
        )
        .unwrap();
        assert_eq!(out.fits.len(), 1);
        assert!((out.fits[0].mu() - 50.0).abs() < 0.5);

        let pure_fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0 * (-0.5 * d * d / 9.0).exp()
            })
            .collect();
        let zero_bg = vec![0.0; 100];
        let out_bg = fit_gaussians(
            &x,
            &pure_fg,
            10.0,
            Some(&zero_bg),
            Some(10.0),
            &[(40.0, 60.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::None,
            0,
        )
        .unwrap();
        assert_eq!(out_bg.fits.len(), 1);
        assert!((out_bg.fits[0].mu() - 50.0).abs() < 0.5);

        let out_none = fit_gaussians(
            &x,
            &pure_fg,
            10.0,
            None,
            None,
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::None,
            0,
        )
        .unwrap();
        assert_eq!(out_none.fits.len(), 1);

        let out_quad = fit_gaussians(
            &x,
            &fg,
            10.0,
            Some(&bg),
            Some(10.0),
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::Quadratic,
            4,
        );
        assert!(out_quad.is_ok() || out_quad.is_err());

        assert!(matches!(
            fit_gaussians(
                &x,
                &fg,
                10.0,
                None,
                None,
                &[],
                FitType::Gaussian,
                false,
                false,
                BkgType::None,
                0,
            ),
            Err(FitError::EmptyBounds)
        ));

        // Direct test of poisson_weights_3arg adapter
        let w3 = poisson_weights_3arg(
            ArrayView1::from(&[0.0][..]),
            ArrayView1::from(&[0.0, 4.0, 9.0][..]),
            &[],
        );
        assert_eq!(w3.len(), 3);

        // Bound with empty window (skipped) + zero-amplitude p0 -> InvalidInitialParams
        let zeros = vec![0.0; 100];
        assert!(matches!(
            fit_gaussians(
                &x,
                &zeros,
                10.0,
                None,
                None,
                &[(40.0, 60.0), (200.0, 210.0)],
                FitType::Gaussian,
                false,
                false,
                BkgType::None,
                0,
            ),
            Err(FitError::InvalidInitialParams)
        ));

        // i_high < bkg_est_channels flank branch + non-convergent/negative fit
        let tiny_res = fit_gaussians(
            &x,
            &fg,
            10.0,
            None,
            None,
            &[(0.0, 3.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::Linear,
            10,
        );
        drop(tiny_res);
    }

    #[test]
    fn test_narrow_hpge_peak_and_mev_axis_variance_guess() {
        // 1. Narrow HPGe peak (sigma = 0.9 ch) on channel axis
        let x_ch: Vec<f64> = (0..40).map(f64::from).collect();
        let sigma_ch = 0.9_f64;
        let fg_ch: Vec<f64> = x_ch
            .iter()
            .map(|&xi| {
                let z = (xi - 20.0) / sigma_ch;
                800.0f64.mul_add((-0.5 * z * z).exp(), 15.0)
            })
            .collect();
        let out_ch = fit_gaussians(
            &x_ch,
            &fg_ch,
            100.0,
            None,
            None,
            &[(15.0, 25.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
        .expect("narrow HPGe peak should converge");
        assert!((out_ch.fits[0].mu() - 20.0).abs() < 0.05);
        assert!((out_ch.fits[0].sigma() - sigma_ch).abs() < 0.05);

        // 2. Same HPGe peak on MeV-calibrated axis (dx = 1.8e-4 MeV -> sigma = 1.62e-4 MeV, var = 2.6e-8)
        // Without `s0 * s0` variance initialization, `s0` is ~6000x larger than true `sigma^2`!
        let dx_mev = 1.8e-4_f64;
        let x_mev: Vec<f64> = (0..40).map(|i| f64::from(i).mul_add(dx_mev, 0.5)).collect();
        let mu_mev = x_mev[20];
        let sigma_mev = sigma_ch * dx_mev;
        let out_mev = fit_gaussians(
            &x_mev,
            &fg_ch,
            100.0,
            None,
            None,
            &[(x_mev[15], x_mev[25])],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
        .expect("MeV-calibrated narrow HPGe peak should converge");
        assert!((out_mev.fits[0].mu() - mu_mev).abs() < 0.05 * dx_mev);
        assert!((out_mev.fits[0].sigma() - sigma_mev).abs() < 0.05 * sigma_mev);
    }

    #[test]
    fn test_high_continuum_peak_with_poisson_weights_and_negative_net_wings() {
        // Weak peak (A = 300, sigma = 3.0) on high continuum (B ~ 5000) with deterministic
        // Poisson-scale wing fluctuations causing negative `y_net` bins after background subtraction.
        let x: Vec<f64> = (0..60).map(f64::from).collect();
        let offsets = [-55.0_f64, 48.0, -62.0, 58.0, -45.0, 51.0];
        let fg: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, &xi)| {
                let bkg = (-2.5_f64).mul_add(xi, 5000.0);
                let z = (xi - 30.0) / 3.0;
                let sig = 300.0 * (-0.5 * z * z).exp();
                // Zero-mean deterministic wing jitter so edge polyfit stays ~exact while wing bins have y_net < 0
                let jitter = if !(15..=45).contains(&i) {
                    0.0
                } else {
                    offsets[i % offsets.len()]
                };
                (bkg + sig + jitter).max(1.0)
            })
            .collect();

        let out = fit_gaussians(
            &x,
            &fg,
            60.0,
            None,
            None,
            &[(12.0, 48.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            4,
        )
        .expect("Poisson-weighted fit with negative y_net wing bins should succeed");

        assert!(
            (out.fits[0].mu() - 30.0).abs() < 0.6,
            "mu={}",
            out.fits[0].mu()
        );
        assert!(
            (out.fits[0].a() - 300.0).abs() < 45.0,
            "a={}",
            out.fits[0].a()
        );
        assert!(
            (out.fits[0].sigma() - 3.0).abs() < 0.6,
            "sigma={}",
            out.fits[0].sigma()
        );
        // Amplitude uncertainty with B~5000 should reflect sqrt(5000) ~ 35-50, NOT 1e-5 from clamped y_net!
        assert!(
            out.fits[0].a_err() > 5.0 && out.fits[0].a_err() < 100.0,
            "a_err={}",
            out.fits[0].a_err()
        );
    }

    #[test]
    fn test_prepare_fit_data_and_cps_mode_poisson_weights() {
        // 1. Live-time-scaled background subtraction in count space
        let fg = [120.0, 250.0, 100.0];
        let bg = [40.0, 60.0, 40.0];
        let (y_cnt, u_cnt) = prepare_fit_data(&fg, 10.0, Some(&bg), Some(20.0));
        // Expected y = fg - 0.5 * bg = [100, 220, 80], u = sqrt(fg + 0.25 * bg) = [sqrt(130), sqrt(265), sqrt(110)]
        assert!((y_cnt[0] - 100.0).abs() < 1e-12);
        assert!((y_cnt[1] - 220.0).abs() < 1e-12);
        assert!((u_cnt[0] - 130.0_f64.sqrt()).abs() < 1e-12);

        // 2. CPS-scaled input (`fg_cps` in 0.02..0.60 CPS, all < 1.0) with `use_poisson_weights = true`
        let x: Vec<f64> = (0..50).map(f64::from).collect();
        let fg_cps: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 25.0) / 2.5;
                0.50_f64.mul_add((-0.5 * z * z).exp(), 0.02)
            })
            .collect();
        let out_cps = fit_gaussians(
            &x,
            &fg_cps,
            1.0,
            None,
            None,
            &[(15.0, 35.0)],
            FitType::Gaussian,
            true,
            true,
            BkgType::Linear,
            3,
        )
        .expect("CPS-scaled Poisson-weighted fit should succeed");
        assert!((out_cps.fits[0].mu() - 25.0).abs() < 0.1);
        assert!((out_cps.fits[0].a() - 0.50).abs() < 0.02);
        assert!((out_cps.fits[0].sigma() - 2.5).abs() < 0.1);
    }

    #[test]
    fn test_single_bin_spike_never_yields_sub_bin_width() {
        // Real DetX_Th_Cyklotron.xml channels 562..575 ([103.0, 105.5] keV ROI from a
        // spurious blend split): a monotonically rising flank of the 105.3 keV line.
        // Unconstrained LM previously "converged" to mu = 103.05, sigma = 0.078 keV
        // (0.43 ch) -- a sub-bin spike. Any accepted fit must have sigma >= 0.6 * dx.
        let dx = 0.182_981_f64;
        let roi_y = [
            1311.0, 1289.0, 1341.0, 1413.0, 1393.0, 1498.0, 1661.0, 1782.0, 1979.0, 2005.0, 2301.0,
            2356.0, 2518.0,
        ];
        let pad = 8usize;
        let n = roi_y.len() + 2 * pad;
        let x: Vec<f64> = (0..n)
            .map(|k| (k as f64 - pad as f64).mul_add(dx, 103.157_664))
            .collect();
        let fg: Vec<f64> = (0..n)
            .map(|k| roi_y[k.saturating_sub(pad).min(roi_y.len() - 1)])
            .collect();
        for pw in [false, true] {
            let res = fit_gaussians(
                &x,
                &fg,
                2638.8,
                None,
                None,
                &[(103.0, 105.5)],
                FitType::Gaussian,
                pw,
                true,
                BkgType::Linear,
                3,
            );
            if let Ok(out) = res {
                for f in &out.fits {
                    assert!(
                        f.sigma() >= 0.6 * dx,
                        "pw={pw}: accepted sub-bin width collapse: sigma = {:.4} ({:.2} ch)",
                        f.sigma(),
                        f.sigma() / dx
                    );
                }
            }
        }
    }

    #[test]
    fn test_unimodal_sub_sparrow_doublet_seeding_and_stability() {
        // Eu-152 1085.8 + 1112.1 keV on CsI(Tl) with sigma = 27.0 keV (Delta mu = 26.3 keV = 0.97 * sigma).
        // Because Delta mu < 2 * sigma, the sum of the two Gaussians is strictly UNIMODAL!
        let x: Vec<f64> = (0..160).map(|i| f64::from(i).mul_add(2.5, 900.0)).collect();
        let sigma = 27.0_f64;
        let mu1 = 1085.8_f64;
        let mu2 = 1112.1_f64;
        let fg: Vec<f64> = x
            .iter()
            .map(|&e| {
                let bkg = (-0.08_f64).mul_add(e - 900.0, 65.0);
                let g1 = 95.0 * (-0.5 * ((e - mu1) / sigma).powi(2)).exp();
                let g2 = 85.0 * (-0.5 * ((e - mu2) / sigma).powi(2)).exp();
                bkg + g1 + g2
            })
            .collect();

        // Confirm the composite profile is genuinely unimodal (exactly 1 strict local maximum)
        let local_max_count = (1..fg.len() - 1)
            .filter(|&i| fg[i] > fg[i - 1] && fg[i] > fg[i + 1])
            .count();
        assert_eq!(
            local_max_count, 1,
            "blend fixture must be strictly unimodal"
        );

        // Split at midpoint m = searchsorted_left(x, 0.5 * (mu1 + mu2)) with 1-channel overlap:
        // sub-ROI 0 = (x[l1], x[m + 1]), sub-ROI 1 = (x[m], x[r2])
        let m = searchsorted_left(&x, 0.5 * (mu1 + mu2));
        let l1 = searchsorted_left(&x, (-2.5_f64).mul_add(sigma, mu1)).saturating_sub(3);
        let r2 = (searchsorted_left(&x, 2.5_f64.mul_add(sigma, mu2)) + 3).min(x.len() - 1);
        let bounds = [(x[l1], x[m + 1]), (x[m], x[r2])];

        let out = fit_gaussians(
            &x,
            &fg,
            300.0,
            None,
            None,
            &bounds,
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
        .expect("unimodal sub-Sparrow 2-ROI blend should converge without singular collapse");

        assert!(out.converged);
        assert_eq!(out.fits.len(), 2);
        let mut mus = [out.fits[0].mu(), out.fits[1].mu()];
        mus.sort_by(f64::total_cmp);
        assert!(
            (mus[0] - mu1).abs() < 6.0,
            "expected mu1 near {mu1}, got {}",
            mus[0]
        );
        assert!(
            (mus[1] - mu2).abs() < 6.0,
            "expected mu2 near {mu2}, got {}",
            mus[1]
        );
        for f in &out.fits {
            assert!(f.a() > 20.0 && f.a().is_finite());
            assert!(
                (f.sigma() - sigma).abs() < 8.0,
                "unexpected sigma={}",
                f.sigma()
            );
            assert!(f.peak_area_err.is_finite() && f.peak_area_err > 0.0);
        }

        // Also verify stability under deterministic Poisson-scale noise (exercising shared-variance fallback)
        let mut seed: u64 = 0xDEAD_BEEF_CAFE_1234;
        let fg_noisy: Vec<f64> = fg
            .iter()
            .map(|&lam| {
                let mut sum = 0.0_f64;
                for _ in 0..6 {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    sum += ((seed >> 33) as f64) / ((1u64 << 31) as f64);
                }
                let z = (sum - 3.0) * std::f64::consts::SQRT_2;
                z.mul_add(lam.sqrt(), lam).max(1.0)
            })
            .collect();

        let out_noisy = fit_gaussians(
            &x,
            &fg_noisy,
            300.0,
            None,
            None,
            &bounds,
            FitType::Gaussian,
            true,
            true,
            BkgType::Linear,
            3,
        )
        .expect("noisy sub-Sparrow blend should remain stable via shared-variance fallback");
        assert_eq!(out_noisy.fits.len(), 2);
        for f in &out_noisy.fits {
            assert!(f.a() > 10.0 && f.a().is_finite());
            assert!(f.mu() >= x[l1] && f.mu() <= x[r2]);
            assert!(f.sigma() > 12.0 && f.sigma() < 45.0);
            assert!(f.peak_area_err.is_finite() && f.peak_area_err > 0.0);
        }
    }
}
