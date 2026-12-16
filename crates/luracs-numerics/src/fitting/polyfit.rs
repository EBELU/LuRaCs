//! Weighted least-squares polynomial fitting with propagated covariance.
//!
//! Internally fits a midpoint-pivoted [`rslmfit::models::Polynomial`] for
//! numerical conditioning on large channel or energy axes, then transforms both
//! coefficients and covariance back to descending `[a_n, …, a_0]` order matching
//! [`crate::helpers::polyval`].

use nalgebra::{DMatrix, DVector};
use rslmfit::models::Polynomial;
use rslmfit::{Model, TrustRegionLm, Weights};
use thiserror::Error;

/// Error returned by [`polyfit_weighted`].
#[derive(Debug, Error)]
pub enum PolyfitError {
    /// Input slices (`x`, `y`, or optional weights `w`) have unequal lengths.
    #[error("x and y length mismatch: {nx} vs {ny}")]
    SizeMismatch {
        /// Length of `x`.
        nx: usize,
        /// Length of `y` or `w`.
        ny: usize,
    },
    /// Fewer data points were supplied than required for `degree`.
    #[error("not enough points for degree {degree}: {got} < {needed}")]
    TooFewPoints {
        /// Requested polynomial degree.
        degree: usize,
        /// Actual number of points supplied.
        got: usize,
        /// Minimum points required (`degree + 1`).
        needed: usize,
    },
    /// Underlying least-squares solver failed to converge or invert the system.
    #[error("polynomial fit failed")]
    SvdFailed,
}

/// Converged polynomial coefficients and covariance matrix from [`polyfit_weighted`].
#[derive(Debug, Clone)]
pub struct PolyfitResult {
    /// Polynomial coefficients in descending degree order (`[a_d, …, a_0]`).
    pub coefficients: Vec<f64>,
    /// `(degree + 1) × (degree + 1)` parameter covariance matrix in descending coefficient order.
    pub covariance: DMatrix<f64>,
}

/// Fits a degree-`degree` polynomial to `(x, y)` with optional weights `w` (`1 / sigma_i`).
///
/// When `cov_scaled` is `true`, scales the parameter covariance by reduced `chi²`.
///
/// # Errors
///
/// - Returns [`PolyfitError::SizeMismatch`] if `x`, `y`, or `w` (when `Some`) differ in length.
/// - Returns [`PolyfitError::TooFewPoints`] if `x.len() < degree + 1`.
/// - Returns [`PolyfitError::SvdFailed`] if the underlying solver fails.
///
/// # Examples
///
/// ```
/// use luracs_numerics::polyfit_weighted;
///
/// let x = [0.0, 1.0, 2.0, 3.0];
/// let y = [1.0, 3.0, 5.0, 7.0]; // y = 2x + 1
/// let res = polyfit_weighted(&x, &y, None, 1, false)?;
/// assert!((res.coefficients[0] - 2.0).abs() < 1e-9);
/// assert!((res.coefficients[1] - 1.0).abs() < 1e-9);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn polyfit_weighted(
    x: &[f64],
    y: &[f64],
    w: Option<&[f64]>,
    degree: usize,
    cov_scaled: bool,
) -> Result<PolyfitResult, PolyfitError> {
    let n = x.len();
    let p = degree + 1;
    if n != y.len() {
        return Err(PolyfitError::SizeMismatch { nx: n, ny: y.len() });
    }
    if n < p {
        return Err(PolyfitError::TooFewPoints {
            degree,
            got: n,
            needed: p,
        });
    }
    if let Some(wv) = w
        && wv.len() != n
    {
        return Err(PolyfitError::SizeMismatch {
            nx: n,
            ny: wv.len(),
        });
    }

    // INVARIANT: Centering `x` around its midpoint `x0` prevents Vandermonde
    // ill-conditioning on large energy/channel axes; `unpivot_matrix` maps the
    // solution and covariance (`T * C * T^T`) back to unshifted descending order.
    let x_min = x.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let x0 = 0.5 * (x_min + x_max);

    let poly = Polynomial::new("p_", degree).with_pivot(x0);
    let model = Model::from(poly.clone());
    let mut params = model.make_params().map_err(|_| PolyfitError::SvdFailed)?;
    model.guess(x, y, &mut params);

    let weights = w.map_or(Weights::Unweighted, |wv| {
        Weights::Direct(wv.iter().map(|&wi| wi * wi).collect())
    });

    let report = model
        .fit(&params, x, y)
        .weights(weights)
        .scale_covar(cov_scaled)
        .solver(TrustRegionLm::default().with_max_iter(64))
        .run()
        .map_err(|_| PolyfitError::SvdFailed)?;

    let c_piv = DVector::from_iterator(
        p,
        (0..p).map(|k| report.value(poly.coeff(k)).unwrap_or(0.0)),
    );
    let t = unpivot_matrix(degree, x0);
    let coeffs_desc = &t * &c_piv;
    let cov_desc = &t * &report.covariance * t.transpose();

    Ok(PolyfitResult {
        coefficients: coeffs_desc.as_slice().to_vec(),
        covariance: cov_desc,
    })
}

/// Exact binomial matrix mapping ascending pivoted coefficients `[c_0, …, c_d]`
/// around `x0` to descending un-pivoted coefficients `[a_d, …, a_0]`.
fn unpivot_matrix(degree: usize, x0: f64) -> DMatrix<f64> {
    let p = degree + 1;
    let mut t = DMatrix::<f64>::zeros(p, p);
    for k in 0..p {
        let mut binom = 1.0_f64;
        for j in 0..=k {
            if j > 0 {
                binom = binom * ((k - j + 1) as f64) / (j as f64);
            }
            let row = degree - j;
            t[(row, k)] = binom * (-x0).powi((k - j) as i32);
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyfit_linear_recovers_exact_coefficients() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 3.0, 5.0, 7.0]; // y = 2x + 1

        let res = polyfit_weighted(&x, &y, None, 1, false).unwrap();

        assert!((res.coefficients[0] - 2.0).abs() < 1e-9);
        assert!((res.coefficients[1] - 1.0).abs() < 1e-9);
        assert_eq!(res.covariance.nrows(), 2);
        assert_eq!(res.covariance.ncols(), 2);
    }

    #[test]
    fn polyfit_quadratic_recovers_all_three_terms() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y: Vec<f64> = x
            .iter()
            .map(|&v| 3.0f64.mul_add(-v, (0.5 * v).mul_add(v, 4.0)))
            .collect();

        let res = polyfit_weighted(&x, &y, None, 2, false).unwrap();

        assert!((res.coefficients[0] - 0.5).abs() < 1e-9);
        assert!((res.coefficients[1] + 3.0).abs() < 1e-9);
        assert!((res.coefficients[2] - 4.0).abs() < 1e-9);
    }

    #[test]
    fn polyfit_rejects_mismatched_lengths_and_too_few_points() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 3.0, 5.0, 7.0];

        assert!(matches!(
            polyfit_weighted(&[1.0], &[1.0, 2.0], None, 1, false),
            Err(PolyfitError::SizeMismatch { nx: 1, ny: 2 })
        ));
        assert!(matches!(
            polyfit_weighted(&[1.0], &[1.0], None, 1, false),
            Err(PolyfitError::TooFewPoints {
                degree: 1,
                got: 1,
                needed: 2
            })
        ));
        assert!(matches!(
            polyfit_weighted(&x, &y, Some(&[1.0]), 1, false),
            Err(PolyfitError::SizeMismatch { nx: 4, ny: 1 })
        ));
    }

    #[test]
    fn polyfit_weighted_downweights_outlier_and_scales_covariance() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 3.0, 5.0, 100.0];
        let w = [1000.0, 1000.0, 1000.0, 0.001];

        let res = polyfit_weighted(&x, &y, Some(&w), 1, true).unwrap();

        assert!((res.coefficients[0] - 2.0).abs() < 1e-3);
        assert!((res.coefficients[1] - 1.0).abs() < 1e-3);
        assert_eq!(res.covariance.nrows(), 2);
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_polyfit_recovers_exact_quadratic(
                a in -10.0_f64..10.0_f64,
                b in -100.0_f64..100.0_f64,
                c in -1000.0_f64..1000.0_f64,
                n in 5_usize..40_usize,
            ) {
                let xs: Vec<f64> = (0..n).map(|i| i as f64).collect();
                let ys: Vec<f64> = xs.iter().map(|&x| a.mul_add(x, b).mul_add(x, c)).collect();
                let res = polyfit_weighted(&xs, &ys, None, 2, false).unwrap();
                prop_assert_eq!(res.coefficients.len(), 3);
                prop_assert!((res.coefficients[0] - a).abs() < 1e-6);
                prop_assert!((res.coefficients[1] - b).abs() < 1e-5);
                prop_assert!((res.coefficients[2] - c).abs() < 1e-4);
            }
        }
    }
}
