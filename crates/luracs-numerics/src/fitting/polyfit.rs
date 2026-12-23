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
#[derive(Debug, Clone, Copy, Error)]
pub enum PolyfitError {
    /// Input slices (`x`, `y`, or optional weights `w`) have unequal lengths.
    #[error("x and y length mismatch: {nx} vs {ny}")]
    SizeMismatch {
        /// Length of `x`.
        nx: usize,
        /// Length of `y` or `w`.
        ny: usize,
    },
    /// Underlying least-squares solver failed to converge or invert the system.
    #[error("polynomial fit failed")]
    SvdFailed,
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
    let num_points = x.len();
    let num_coeffs = degree.checked_add(1).ok_or(PolyfitError::SvdFailed)?;
    if num_points != y.len() {
        return Err(PolyfitError::SizeMismatch {
            nx: num_points,
            ny: y.len(),
        });
    }
    if num_points < num_coeffs {
        return Err(PolyfitError::TooFewPoints {
            degree,
            got: num_points,
            needed: num_coeffs,
        });
    }
    if let Some(weights_slice) = w
        && weights_slice.len() != num_points
    {
        return Err(PolyfitError::SizeMismatch {
            nx: num_points,
            ny: weights_slice.len(),
        });
    }
    if !x.iter().all(|val| val.is_finite())
        || !y.iter().all(|val| val.is_finite())
        || w.is_some_and(|weights_slice| {
            !weights_slice
                .iter()
                .all(|&val| val.is_finite() && val >= 0.0_f64)
        })
    {
        return Err(PolyfitError::SvdFailed);
    }

    // INVARIANT: Centering `x` around its midpoint `x0` prevents Vandermonde
    // ill-conditioning on large energy/channel axes; `unpivot_matrix` maps the
    // solution and covariance (`T * C * T^T`) back to unshifted descending order.
    let x_min = x.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let x0 = f64::midpoint(x_min, x_max);

    let poly = Polynomial::new("p_", degree).with_pivot(x0);
    let model = Model::from(poly.clone());
    let mut params = model
        .make_params()
        .map_err(|_err| PolyfitError::SvdFailed)?;
    model.guess(x, y, &mut params);

    let weights = w.map_or(Weights::Unweighted, |weights_slice| {
        Weights::Direct(
            weights_slice
                .iter()
                .map(|&weight| weight * weight)
                .collect(),
        )
    });

    let report = model
        .fit(&params, x, y)
        .weights(weights)
        .scale_covar(cov_scaled)
        .solver(TrustRegionLm::default().with_max_iter(64))
        .run()
        .map_err(|_err| PolyfitError::SvdFailed)?;

    let c_piv = DVector::from_iterator(
        num_coeffs,
        (0..num_coeffs).map(|idx| report.value(poly.coeff(idx)).unwrap_or(0.0_f64)),
    );
    let transform = unpivot_matrix(degree, x0);
    let mut coeffs_desc = DVector::zeros(num_coeffs);
    transform.mul_to(&c_piv, &mut coeffs_desc);
    let mut temp = DMatrix::zeros(num_coeffs, num_coeffs);
    transform.mul_to(&report.covariance, &mut temp);
    let mut cov_desc = DMatrix::zeros(num_coeffs, num_coeffs);
    temp.mul_to(&transform.transpose(), &mut cov_desc);

    Ok(PolyfitResult {
        coefficients: coeffs_desc.as_slice().to_vec(),
        covariance: cov_desc,
    })
}

/// Exact binomial matrix mapping ascending pivoted coefficients `[c_0, …, c_d]`
/// around `x0` to descending un-pivoted coefficients `[a_d, …, a_0]`.
fn unpivot_matrix(degree: usize, x0: f64) -> DMatrix<f64> {
    let num_coeffs = degree.saturating_add(1);
    let mut transform = DMatrix::<f64>::zeros(num_coeffs, num_coeffs);
    for col in 0..num_coeffs {
        let mut binom = 1.0_f64;
        for sub in 0..=col {
            if sub > 0 {
                let numer = u32::try_from(col.saturating_sub(sub).saturating_add(1))
                    .map_or(f64::NAN, f64::from);
                let denom = u32::try_from(sub).map_or(f64::NAN, f64::from);
                binom = binom * numer / denom;
            }
            let row = degree.saturating_sub(sub);
            let exp = i32::try_from(col.saturating_sub(sub)).unwrap_or(i32::MAX);
            if let Some(cell) = transform.get_mut((row, col)) {
                *cell = binom * (-x0).powi(exp);
            }
        }
    }
    transform
}

#[cfg(test)]
mod tests {
    use super::*;

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_polyfit_recovers_exact_quadratic(
                coeff_a in -10.0_f64..10.0_f64,
                coeff_b in -100.0_f64..100.0_f64,
                coeff_c in -1000.0_f64..1000.0_f64,
                num_pts in 5_u32..40_u32,
            ) {
                let xs: Vec<f64> = (0_u32..num_pts).map(f64::from).collect();
                let ys: Vec<f64> = xs
                    .iter()
                    .map(|&x_val| coeff_a.mul_add(x_val, coeff_b).mul_add(x_val, coeff_c))
                    .collect();
                let res = polyfit_weighted(&xs, &ys, None, 2, false).unwrap();
                prop_assert_eq!(res.coefficients.len(), 3);
                let c2 = res.coefficients.first().copied().unwrap();
                let c1 = res.coefficients.get(1).copied().unwrap();
                let c0 = res.coefficients.get(2).copied().unwrap();
                prop_assert!((c2 - coeff_a).abs() < 1e-6_f64);
                prop_assert!((c1 - coeff_b).abs() < 1e-5_f64);
                prop_assert!((c0 - coeff_c).abs() < 1e-4_f64);
            }
        }
    }

    #[test]
    fn polyfit_linear_recovers_exact_coefficients() {
        let xs = [0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64];
        let ys = [1.0_f64, 3.0_f64, 5.0_f64, 7.0_f64]; // y = 2x + 1

        let res = polyfit_weighted(&xs, &ys, None, 1, false).unwrap();
        assert_eq!(res.coefficients.len(), 2);
        let c1 = res.coefficients.first().copied().unwrap();
        let c0 = res.coefficients.get(1).copied().unwrap();

        assert!((c1 - 2.0_f64).abs() < 1e-9_f64);
        assert!((c0 - 1.0_f64).abs() < 1e-9_f64);
        assert_eq!(res.covariance.nrows(), 2);
        assert_eq!(res.covariance.ncols(), 2);
    }

    #[test]
    fn polyfit_quadratic_recovers_all_three_terms() {
        let xs = [0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64];
        let ys: Vec<f64> = xs
            .iter()
            .map(|&val| 3.0_f64.mul_add(-val, (0.5_f64 * val).mul_add(val, 4.0_f64)))
            .collect();

        let res = polyfit_weighted(&xs, &ys, None, 2, false).unwrap();
        assert_eq!(res.coefficients.len(), 3);
        let c2 = res.coefficients.first().copied().unwrap();
        let c1 = res.coefficients.get(1).copied().unwrap();
        let c0 = res.coefficients.get(2).copied().unwrap();

        assert!((c2 - 0.5_f64).abs() < 1e-9_f64);
        assert!((c1 + 3.0_f64).abs() < 1e-9_f64);
        assert!((c0 - 4.0_f64).abs() < 1e-9_f64);
    }

    #[test]
    fn polyfit_rejects_mismatched_lengths_and_too_few_points() {
        let xs = [0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64];
        let ys = [1.0_f64, 3.0_f64, 5.0_f64, 7.0_f64];

        assert!(matches!(
            polyfit_weighted(&[1.0_f64], &[1.0_f64, 2.0_f64], None, 1, false),
            Err(PolyfitError::SizeMismatch { nx: 1, ny: 2 })
        ));
        assert!(matches!(
            polyfit_weighted(&[1.0_f64], &[1.0_f64], None, 1, false),
            Err(PolyfitError::TooFewPoints {
                degree: 1,
                got: 1,
                needed: 2
            })
        ));
        assert!(matches!(
            polyfit_weighted(&xs, &ys, Some(&[1.0_f64]), 1, false),
            Err(PolyfitError::SizeMismatch { nx: 4, ny: 1 })
        ));
    }

    #[test]
    fn polyfit_weighted_downweights_outlier_and_scales_covariance() {
        let xs = [0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64];
        let ys = [1.0_f64, 3.0_f64, 5.0_f64, 100.0_f64];
        let weights = [1_000.0_f64, 1_000.0_f64, 1_000.0_f64, 0.001_f64];

        let res = polyfit_weighted(&xs, &ys, Some(&weights), 1, true).unwrap();
        assert_eq!(res.coefficients.len(), 2);
        let c1 = res.coefficients.first().copied().unwrap();
        let c0 = res.coefficients.get(1).copied().unwrap();

        assert!((c1 - 2.0_f64).abs() < 1e-3_f64);
        assert!((c0 - 1.0_f64).abs() < 1e-3_f64);
        assert_eq!(res.covariance.nrows(), 2);
    }
}
