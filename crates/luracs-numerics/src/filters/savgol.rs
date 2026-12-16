//! Savitzky-Golay filtering (coefficients + zero-copy interior correlation).
//!
//! Reproduces `scipy.signal.savgol_filter(..., mode="reflect")` exactly:
//! left pad is `y[half], y[half-1], …, y[1]`, and right pad is
//! `y[n-2], y[n-3], …, y[n-1-half]`.
//!
//! Because `np.convolve(ypad, coeffs[::-1], mode="valid")` reverses `coeffs`
//! twice, the operation reduces directly to correlation:
//! `out[i] = Σⱼ ypad[i + j] · coeffs[j]`.

use nalgebra::DMatrix;
use ndarray::ArrayView1;
use thiserror::Error;

pub use crate::helpers::median;

/// Errors returned by Savitzky–Golay coefficient computation and filtering.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SavgolError {
    /// Window length was zero or even.
    #[error("window_length must be odd (got {0})")]
    EvenWindow(usize),
    /// Polynomial order was greater than or equal to `window_length`.
    #[error("polyorder ({polyorder}) must be < window_length ({window})")]
    PolyorderTooLarge {
        /// Requested polynomial order.
        polyorder: usize,
        /// Requested window length.
        window: usize,
    },
    /// Derivative order exceeded `polyorder`.
    #[error("deriv ({deriv}) must be <= polyorder ({polyorder})")]
    DerivTooLarge {
        /// Requested derivative order.
        deriv: usize,
        /// Requested polynomial order.
        polyorder: usize,
    },
    /// Signal length was `<= window_length / 2`, which cannot support reflection padding.
    #[error("signal length ({signal}) must be > half window_length ({half})")]
    SignalTooShort {
        /// Input signal length.
        signal: usize,
        /// Half window length (`window_length / 2`).
        half: usize,
    },
    /// SVD failed when computing the Vandermonde pseudo-inverse.
    #[error("pseudo-inverse of Vandermonde matrix failed (SVD did not converge)")]
    PinvFailed,
}

/// Convenience result alias for [`SavgolError`].
pub type SavgolResult<T> = std::result::Result<T, SavgolError>;

/// Computes Savitzky–Golay correlation coefficients for a given window, polynomial order, and derivative.
///
/// `coeffs[j]` are the weights applied to samples `[i..i + window_length)`
/// to produce the smoothed value (or `deriv`-th derivative) at the window center.
///
/// # Errors
///
/// Returns:
/// - [`SavgolError::EvenWindow`] if `window_length` is zero or even.
/// - [`SavgolError::PolyorderTooLarge`] if `polyorder >= window_length`.
/// - [`SavgolError::DerivTooLarge`] if `deriv > polyorder`.
/// - [`SavgolError::PinvFailed`] if the Vandermonde SVD fails.
pub fn savgol_coeffs(
    window_length: usize,
    polyorder: usize,
    deriv: usize,
) -> SavgolResult<Vec<f64>> {
    // INVARIANT: Odd window_length creates a symmetric [-half..=half] grid centered at 0
    // so row `deriv` of V⁺ scaled by `deriv!` evaluates the exact central derivative.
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

    // Extract only row `deriv` of V⁺ = V · Σ⁻¹ · Uᵀ:
    // (V⁺)[deriv, i] = Σₖ V[deriv, k] · U[i, k] / s[k] = Σₖ Vt[k, deriv] · U[i, k] / s[k]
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

#[inline]
fn factorial(n: usize) -> u64 {
    (1..=n as u64).product()
}

/// Applies a Savitzky–Golay filter using `mode="reflect"` boundary padding.
///
/// Returns `(filtered, coeffs)`.
///
/// # Errors
///
/// Returns any [`SavgolError`] from [`savgol_coeffs`] or [`savgol_filter_with_coeffs`].
///
/// # Examples
///
/// ```
/// use luracs_numerics::filters::savgol::savgol_filter;
///
/// // A quadratic Savitzky-Golay filter preserves a quadratic polynomial exactly.
/// let y: Vec<f64> = (0..9).map(|i| (i as f64).powi(2)).collect();
/// let (smoothed, _coeffs) = savgol_filter(&y, 5, 2, 0)?;
/// assert!((smoothed[4] - 16.0).abs() < 1e-10);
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
/// Uses `3 * half` edge buffers so the interior `half..(n - half)` is
/// correlated zero-copy directly from `y`.
///
/// # Errors
///
/// Returns:
/// - [`SavgolError::EvenWindow`] if `coeffs.len()` is zero or even.
/// - [`SavgolError::SignalTooShort`] if `y.len() <= coeffs.len() / 2`.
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
