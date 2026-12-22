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
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum SavgolError {
    /// Derivative order exceeds `polyorder`.
    #[error("deriv ({deriv}) must be <= polyorder ({polyorder})")]
    DerivTooLarge {
        /// Requested derivative order.
        deriv: usize,
        /// Supplied polynomial order.
        polyorder: usize,
    },
    /// Window length is zero or even (must be positive and odd).
    #[error("window_length must be odd (got {0})")]
    EvenWindow(usize),
    /// SVD of the Vandermonde design matrix failed to produce `U` or `V^T`.
    #[error("pseudo-inverse of Vandermonde matrix failed (SVD did not converge)")]
    PinvFailed,
    /// Polynomial order is greater than or equal to `window_length`.
    #[error("polyorder ({polyorder}) must be < window_length ({window})")]
    PolyorderTooLarge {
        /// Requested polynomial order.
        polyorder: usize,
        /// Supplied window length.
        window: usize,
    },
    /// Signal length does not exceed `window_length / 2`, making reflection padding undefined.
    #[error("signal length ({signal}) must be > half window_length ({half})")]
    SignalTooShort {
        /// Input signal length.
        signal: usize,
        /// Half window length (`window_length / 2`).
        half: usize,
    },
}

/// Convenience `Result` alias for [`SavgolError`].
pub type SavgolResult<T> = Result<T, SavgolError>;

#[inline]
fn factorial_f64(n: usize) -> f64 {
    let mut prod = 1.0_f64;
    for step in 1..=n {
        prod *= f64::from(u32::try_from(step).unwrap_or(u32::MAX));
    }
    prod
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

    let half = (window_length / 2).cast_signed();
    let cols = polyorder.saturating_add(1);

    // Vandermonde matrix V[i, j] = x[i]^j, j in 0..=polyorder.
    let vandermonde = DMatrix::<f64>::from_fn(window_length, cols, |row, col| {
        let offset = row.cast_signed().saturating_sub(half);
        let x_pos = f64::from(i32::try_from(offset).unwrap_or(i32::MAX));
        let exp = i32::try_from(col).unwrap_or(i32::MAX);
        x_pos.powi(exp)
    });

    let svd = vandermonde.svd(true, true);
    let left_u = svd.u.ok_or(SavgolError::PinvFailed)?;
    let vt = svd.v_t.ok_or(SavgolError::PinvFailed)?;
    let singular_vals = svd.singular_values;

    let max_s = singular_vals.iter().copied().fold(0.0_f64, f64::max);
    let tol = max_s * 1e-10_f64;
    let fact = factorial_f64(deriv);

    // INVARIANT: Row `deriv` of the Moore-Penrose pseudoinverse V^+ = V * S^-1 * U^T
    // scaled by `deriv!` gives the exact minimum-norm correlation weights for the
    // `deriv`-th derivative at x = 0; singular values <= 1e-10 * max_s are truncated.
    let mut coeffs = vec![0.0_f64; window_length];
    for (mode_idx, &sigma) in singular_vals.iter().enumerate() {
        if sigma <= tol {
            continue;
        }
        let Some(&vt_val) = vt.get((mode_idx, deriv)) else {
            continue;
        };
        let scale = (vt_val / sigma) * fact;
        let col = left_u.column(mode_idx);
        for (coeff, &u_val) in coeffs.iter_mut().zip(col.iter()) {
            *coeff = scale.mul_add(u_val, *coeff);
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
    let two_half = half.saturating_mul(2);
    let three_half = half.saturating_mul(3);

    // Handle short signals where left and right reflection zones overlap
    // (half < n < window_length).
    if n < window_length {
        let mut ypad = Vec::with_capacity(n.saturating_add(two_half));
        ypad.extend(y.get(1..=half).into_iter().flatten().rev().copied());
        ypad.extend_from_slice(y);
        for offset in 0..half {
            if let Some(&val) = y.get(n.saturating_sub(2).saturating_sub(offset)) {
                ypad.push(val);
            }
        }
        for window in ypad.windows(window_length).take(n) {
            out.push(ArrayView1::from(window).dot(&coeffs_view));
        }
        return Ok(out);
    }

    // 1. Left boundary (`half` output samples): requires `3 * half` samples.
    let mut left_buf = Vec::with_capacity(three_half);
    left_buf.extend(y.get(1..=half).into_iter().flatten().rev().copied());
    if let Some(head) = y.get(..two_half) {
        left_buf.extend_from_slice(head);
    }
    for window in left_buf.windows(window_length).take(half) {
        out.push(ArrayView1::from(window).dot(&coeffs_view));
    }

    // 2. Interior (`n - 2 * half` output samples): zero-copy directly on `y`.
    for window in y.windows(window_length) {
        out.push(ArrayView1::from(window).dot(&coeffs_view));
    }

    // 3. Right boundary (`half` output samples): requires `3 * half` samples.
    let mut right_buf = Vec::with_capacity(three_half);
    if let Some(tail) = y.get(n.saturating_sub(two_half)..) {
        right_buf.extend_from_slice(tail);
    }
    for offset in 0..half {
        if let Some(&val) = y.get(n.saturating_sub(2).saturating_sub(offset)) {
            right_buf.push(val);
        }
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
    fn savgol_errors_and_short_signal_path() {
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
            savgol_filter_with_coeffs(&[1.0_f64, 2.0_f64], &[1.0_f64, 2.0_f64]),
            Err(SavgolError::EvenWindow(2))
        ));
        assert!(matches!(
            savgol_filter_with_coeffs(&[1.0_f64, 2.0_f64], &coeffs),
            Err(SavgolError::SignalTooShort { .. })
        ));

        // Short signal where half < n < window_length (2 < 4 < 5)
        let short_out =
            savgol_filter_with_coeffs(&[1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64], &coeffs).unwrap();
        assert_eq!(short_out.len(), 4);
        for val in short_out {
            assert!((val - 1.0_f64).abs() < 1e-10_f64);
        }
    }
}
