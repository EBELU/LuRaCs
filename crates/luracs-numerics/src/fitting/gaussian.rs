//! Multi-peak evaluation helpers and analytical Jacobians using native
//! `[amplitude, mu, sigma]` (standard deviation $\sigma$, not $\sigma^2$)
//! parameterization, backed by `luracs-fit`.

use luracs_fit::Component;
use luracs_fit::models::Bortel;
use ndarray::{Array1, Array2, ArrayView1};

use super::fit_result::FitType;

/// Sum of N Gaussians at every point of `x`.
///
/// `params` is a flat array of `[A1, mu1, sigma1, A2, mu2, sigma2, …]` where
/// `sigma` is the standard deviation $\sigma$ (not $\sigma^2$). Trailing partial
/// groups are ignored; use [`try_multi_gaussian`] to reject them.
pub fn multi_gaussian(x: ArrayView1<'_, f64>, params: &[f64]) -> Array1<f64> {
    let mut y = Array1::<f64>::zeros(x.len());

    for group in params.as_chunks::<3>().0 {
        let [a, mu, sigma] = *group;
        let inv_s = 1.0 / sigma;
        for (yi, &xj) in y.iter_mut().zip(x.iter()) {
            let z = (xj - mu) * inv_s;
            *yi = a.mul_add((-0.5 * z * z).exp(), *yi);
        }
    }

    y
}

/// Evaluate one or more peaks of `fit_type` at every point in `x`.
///
/// - `FitType::Gaussian`: `params` contains `[A, mu, sigma]` triples.
/// - `FitType::SkewedGaussian`: `params` contains `[area, mu, sigma, tau]` quadruples.
/// - `FitType::None`: returns zeros.
pub fn eval_peak_curve(x: ArrayView1<'_, f64>, fit_type: FitType, params: &[f64]) -> Array1<f64> {
    match fit_type {
        FitType::None => Array1::zeros(x.len()),
        FitType::Gaussian => multi_gaussian(x, params),
        FitType::SkewedGaussian => {
            let mut y = vec![0.0_f64; x.len()];
            let mut buf = vec![0.0_f64; x.len()];
            let x_slice: Vec<f64> = x.iter().copied().collect();
            let bortel = Bortel::new("b_");
            for group in params.as_chunks::<4>().0 {
                bortel.eval_into(&x_slice, group, &mut buf);
                for (yi, &bi) in y.iter_mut().zip(buf.iter()) {
                    *yi += bi;
                }
            }
            Array1::from_vec(y)
        }
    }
}

/// Analytical Jacobian of [`multi_gaussian`] w.r.t. `[A, mu, sigma]`.
///
/// Returns a matrix of shape `(x.len(), params.len())`. Column order within
/// each Gaussian: `[∂/∂A, ∂/∂μ, ∂/∂σ]`.
pub fn multi_gaussian_jacobian(x: ArrayView1<'_, f64>, params: &[f64]) -> Array2<f64> {
    let m = x.len();
    let n = params.len();
    let mut jac = Array2::<f64>::zeros((m, n));

    for (i, group) in params.as_chunks::<3>().0.iter().enumerate() {
        let [a, mu, sigma] = *group;
        let inv_s = 1.0 / sigma;

        for r in 0..m {
            let z = (x[r] - mu) * inv_s;
            let e = (-0.5 * z * z).exp();
            let ae_inv_s = a * e * inv_s;
            jac[(r, 3 * i)] = e;
            jac[(r, 3 * i + 1)] = ae_inv_s * z;
            jac[(r, 3 * i + 2)] = ae_inv_s * z * z;
        }
    }

    jac
}

// ---------------------------------------------------------------------------
// Optional validated wrappers
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
#[error("params length {len} is not a multiple of 3 (each Gaussian needs A, mu, sigma)")]
pub struct ParamLenError {
    pub len: usize,
}

/// Same as [`multi_gaussian`], but returns `Err` if `params.len() % 3 != 0`.
pub fn try_multi_gaussian(
    x: ArrayView1<'_, f64>,
    params: &[f64],
) -> Result<Array1<f64>, ParamLenError> {
    if !params.len().is_multiple_of(3) {
        return Err(ParamLenError { len: params.len() });
    }
    Ok(multi_gaussian(x, params))
}

pub fn try_multi_gaussian_jacobian(
    x: ArrayView1<'_, f64>,
    params: &[f64],
) -> Result<Array2<f64>, ParamLenError> {
    if !params.len().is_multiple_of(3) {
        return Err(ParamLenError { len: params.len() });
    }
    Ok(multi_gaussian_jacobian(x, params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multi_gaussian_and_jacobian() {
        let x = Array1::from_vec(vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        let params = [10.0, 2.0, 1.5];

        let y = try_multi_gaussian(x.view(), &params).unwrap();
        assert!((y[2] - 10.0).abs() < 1e-12);
        assert!((y[0] - y[4]).abs() < 1e-12);

        let jac = try_multi_gaussian_jacobian(x.view(), &params).unwrap();
        assert_eq!(jac.dim(), (5, 3));
        assert!((jac[(2, 0)] - 1.0).abs() < 1e-12);
        assert!(jac[(2, 1)].abs() < 1e-12);
        assert!(jac[(2, 2)].abs() < 1e-12);

        // Verify d/dsigma against central difference at x = 3.0
        let h = 1e-6;
        let yp = try_multi_gaussian(x.view(), &[10.0, 2.0, 1.5 + h]).unwrap();
        let ym = try_multi_gaussian(x.view(), &[10.0, 2.0, 1.5 - h]).unwrap();
        let fd = (yp[3] - ym[3]) / (2.0 * h);
        assert!((fd - jac[(3, 2)]).abs() < 1e-7);

        assert!(try_multi_gaussian(x.view(), &[1.0, 2.0]).is_err());
        assert!(try_multi_gaussian_jacobian(x.view(), &[1.0]).is_err());
    }
}
