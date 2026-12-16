//! Savitzky–Golay smoothing and derivative filtering with zero-copy interior correlation.
//!
//! Uses non-repeating reflection padding at both ends (`y[half], …, y[1]` on the left
//! and `y[n-2], …, y[n-1-half]` on the right) and evaluates correlation directly:
//! `out[i] = sum_j ypad[i + j] * coeffs[j]`.

use nalgebra::DMatrix;
use ndarray::ArrayView1;
use thiserror::Error;

pub use crate::helpers::median;

/// Error returned by Savitzky–Golay coefficient computation or filtering.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SavgolError {
    /// Window length is zero or even (must be positive and odd).
    #[error("window_length must be odd (got {0})")]
    EvenWindow(usize),
    /// Polynomial order is greater than or equal to `window_length`.
    #[error("polyorder ({polyorder}) must be < window_length ({window})")]
    PolyorderTooLarge {
        /// Requested polynomial order.
        polyorder: usize,
        /// Supplied window length.
        window: usize,
    },
    /// Derivative order exceeds `polyorder`.
    #[error("deriv ({deriv}) must be <= polyorder ({polyorder})")]
    DerivTooLarge {
        /// Requested derivative order.
        deriv: usize,
        /// Supplied polynomial order.
        polyorder: usize,
    },
    /// Signal length does not exceed `window_length / 2`, making reflection padding undefined.
    #[error("signal length ({signal}) must be > half window_length ({half})")]
    SignalTooShort {
        /// Input signal length.
        signal: usize,
        /// Half window length (`window_length / 2`).
        half: usize,
    },
    /// SVD of the Vandermonde design matrix failed to produce `U` or `V^T`.
    #[error("pseudo-inverse of Vandermonde matrix failed (SVD did not converge)")]
    PinvFailed,
}

/// Convenience `Result` alias for [`SavgolError`].
pub type SavgolResult<T> = std::result::Result<T, SavgolError>;

#[inline]
fn factorial(n: usize) -> u64 {
    (1..=n as u64).product()
}

/// Computes Savitzky–Golay correlation coefficients for a window of length `window_length`.
///
/// `coeffs[j]` weights sample `i + j` to estimate the `deriv`-th derivative of a
/// degree-`polyorder` local polynomial at the window center.
///
/// # Errors
///
/// - Returns [`SavgolError::EvenWindow`] if `window_length` is zero or even.
/// - Returns [`SavgolError::PolyorderTooLarge`] if `polyorder >= window_length`.
/// - Returns [`SavgolError::DerivTooLarge`] if `deriv > polyorder`.
/// - Returns [`SavgolError::PinvFailed`] if the Vandermonde SVD fails.
pub fn savgol_coeffs(
    window_length: usize,
    polyorder: usize,
    deriv: usize,
) -> SavgolResult<Vec<f64>> {
    if window_length == 0 || window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length));
    }
    if polyorder >= window_length {
        return Err(SavgolError::PolyorderTooLarge {
            polyorder,
            window: window_length,
        });
    }
    if deriv > polyorder {
        return Err(SavgolError::DerivTooLarge { deriv, polyorder });
    }

    let half = (window_length / 2) as isize;
    let cols = polyorder + 1;

    // Vandermonde matrix V[i, j] = x[i]^j, j in 0..=polyorder.
    let v = DMatrix::<f64>::from_fn(window_length, cols, |i, j| {
        let x = (i as isize - half) as f64;
        x.powi(j as i32)
    });

    let svd = v.svd(true, true);
    let u = svd.u.ok_or(SavgolError::PinvFailed)?;
    let vt = svd.v_t.ok_or(SavgolError::PinvFailed)?;
    let s = svd.singular_values;

    let max_s = s.iter().copied().fold(0.0_f64, f64::max);
    let tol = max_s * 1e-10;
    let fact = factorial(deriv) as f64;

    // INVARIANT: Row `deriv` of the Moore-Penrose pseudoinverse V^+ = V * S^-1 * U^T
    // scaled by `deriv!` gives the exact minimum-norm correlation weights for the
    // `deriv`-th derivative at x = 0; singular values <= 1e-10 * max_s are truncated.
    let mut coeffs = vec![0.0; window_length];
    for k in 0..s.len() {
        if s[k] <= tol {
            continue;
        }
        let scale = (vt[(k, deriv)] / s[k]) * fact;
        for i in 0..window_length {
            coeffs[i] = scale.mul_add(u[(i, k)], coeffs[i]);
        }
    }

    Ok(coeffs)
}

/// Applies a Savitzky–Golay smoothing or derivative filter with reflection boundary padding.
///
/// Returns `(filtered, coeffs)`.
///
/// # Errors
///
/// Propagates validation or SVD errors from [`savgol_coeffs`] and
/// [`savgol_filter_with_coeffs`].
///
/// # Examples
///
/// ```
/// use luracs_numerics::savgol_filter;
///
/// // A quadratic polynomial is reproduced exactly by a degree-2 Savitzky–Golay filter.
/// let y: Vec<f64> = (0..11).map(|i| (i as f64).powi(2)).collect();
/// let (smoothed, coeffs) = savgol_filter(&y, 5, 2, 0)?;
/// assert_eq!(coeffs.len(), 5);
/// assert!((smoothed[5] - 25.0).abs() < 1e-10);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn savgol_filter(
    y: &[f64],
    window_length: usize,
    polyorder: usize,
    deriv: usize,
) -> SavgolResult<(Vec<f64>, Vec<f64>)> {
    let coeffs = savgol_coeffs(window_length, polyorder, deriv)?;
    let out = savgol_filter_with_coeffs(y, &coeffs)?;
    Ok((out, coeffs))
}

/// Applies a Savitzky–Golay filter using precomputed `coeffs` from [`savgol_coeffs`].
///
/// Uses `3 * half` boundary buffers so the interior `half..(n - half)` is correlated
/// zero-copy directly from `y`.
///
/// # Errors
///
/// - Returns [`SavgolError::EvenWindow`] if `coeffs.len()` is zero or even.
/// - Returns [`SavgolError::SignalTooShort`] if `y.len() <= coeffs.len() / 2`.
pub fn savgol_filter_with_coeffs(y: &[f64], coeffs: &[f64]) -> SavgolResult<Vec<f64>> {
    let window_length = coeffs.len();
    if window_length == 0 || window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length));
    }

    let half = window_length / 2;
    let n = y.len();
    if n <= half {
        return Err(SavgolError::SignalTooShort { signal: n, half });
    }

    let mut out = Vec::with_capacity(n);
    let coeffs_view = ArrayView1::from(coeffs);

    // Handle short signals where left and right reflection zones overlap
    // (half < n < window_length).
    if n < window_length {
        let mut ypad = Vec::with_capacity(n + 2 * half);
        for i in (1..=half).rev() {
            ypad.push(y[i]);
        }
        ypad.extend_from_slice(y);
        for k in 0..half {
            ypad.push(y[n - 2 - k]);
        }
        for window in ypad.windows(window_length).take(n) {
            out.push(ArrayView1::from(window).dot(&coeffs_view));
        }
        return Ok(out);
    }

    // 1. Left boundary (`half` output samples): requires `3 * half` samples.
    let mut left_buf = Vec::with_capacity(3 * half);
    for i in (1..=half).rev() {
        left_buf.push(y[i]);
    }
    left_buf.extend_from_slice(&y[..2 * half]);
    for window in left_buf.windows(window_length).take(half) {
        out.push(ArrayView1::from(window).dot(&coeffs_view));
    }

    // 2. Interior (`n - 2 * half` output samples): zero-copy directly on `y`.
    for window in y.windows(window_length) {
        out.push(ArrayView1::from(window).dot(&coeffs_view));
    }

    // 3. Right boundary (`half` output samples): requires `3 * half` samples.
    let mut right_buf = Vec::with_capacity(3 * half);
    right_buf.extend_from_slice(&y[(n - 2 * half)..]);
    for k in 0..half {
        right_buf.push(y[n - 2 - k]);
    }
    for window in right_buf.windows(window_length).take(half) {
        out.push(ArrayView1::from(window).dot(&coeffs_view));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_savgol_errors_and_short_signal_path() {
        assert!(matches!(
            savgol_coeffs(4, 2, 0),
            Err(SavgolError::EvenWindow(4))
        ));
        assert!(matches!(
            savgol_coeffs(3, 3, 0),
            Err(SavgolError::PolyorderTooLarge { .. })
        ));
        assert!(matches!(
            savgol_coeffs(5, 2, 3),
            Err(SavgolError::DerivTooLarge { .. })
        ));

        let coeffs = savgol_coeffs(5, 2, 0).unwrap();
        assert!(matches!(
            savgol_filter_with_coeffs(&[1.0, 2.0], &[1.0, 2.0]),
            Err(SavgolError::EvenWindow(2))
        ));
        assert!(matches!(
            savgol_filter_with_coeffs(&[1.0, 2.0], &coeffs),
            Err(SavgolError::SignalTooShort { .. })
        ));

        // Short signal where half < n < window_length (2 < 4 < 5)
        let short_out = savgol_filter_with_coeffs(&[1.0, 1.0, 1.0, 1.0], &coeffs).unwrap();
        assert_eq!(short_out.len(), 4);
        for v in short_out {
            assert!((v - 1.0).abs() < 1e-10);
        }
    }
}
