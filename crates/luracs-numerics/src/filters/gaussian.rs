//! One-dimensional Gaussian smoothing kernel and filter.

use super::edge::EdgeMode;
use super::simple::correlate1d;

/// Smooths `signal` with a normalized 1-D Gaussian kernel of width `window_size` and standard deviation `sigma`.
///
/// Returns an empty `Vec` if `signal` is empty, `window_size` is zero or even, or
/// `sigma` is non-positive or non-finite.
#[must_use]
pub fn gaussian_filter_1d(
    signal: &[f64],
    window_size: usize,
    sigma: f64,
    edge_mode: EdgeMode,
) -> Vec<f64> {
    let Some(kernel) = gaussian_kernel(window_size, sigma) else {
        return Vec::new();
    };

    // NOTE: Gaussian kernels are even-symmetric, so correlation equals convolution
    // without allocating a reversed copy.
    correlate1d(signal, &kernel, edge_mode)
}

/// Builds a normalized 1-D Gaussian kernel of length `window_size` with standard deviation `sigma`.
///
/// Returns `None` if `window_size` is zero or even, or if `sigma` is non-positive or non-finite.
#[must_use]
pub fn gaussian_kernel(window_size: usize, sigma: f64) -> Option<Vec<f64>> {
    if window_size == 0 || window_size.is_multiple_of(2) || sigma <= 0.0_f64 || !sigma.is_finite() {
        return None;
    }

    let radius = window_size / 2;
    let inv_sigma = 1.0_f64 / sigma;
    let mut kernel = vec![0.0_f64; window_size];

    // Compute half the kernel and mirror (cuts exp() calls in half & avoids sigma^2 overflow).
    let (left, right_with_center) = kernel.split_at_mut(radius);
    let mut sum = 1.0_f64;
    if let Some((center, right)) = right_with_center.split_first_mut() {
        *center = 1.0_f64;
        let mut offset = 0.0_f64;
        for (left_slot, right_slot) in left.iter_mut().rev().zip(right.iter_mut()) {
            offset += 1.0_f64;
            let scaled = offset * inv_sigma;
            let weight = (-0.5_f64 * scaled * scaled).exp();
            *left_slot = weight;
            *right_slot = weight;
            sum = 2.0_f64.mul_add(weight, sum);
        }
    }

    let inv_sum = 1.0_f64 / sum;
    for coeff in &mut kernel {
        *coeff *= inv_sum;
    }

    Some(kernel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_kernel_and_filter() {
        assert!(gaussian_kernel(0, 1.0).is_none());
        assert!(gaussian_kernel(4, 1.0).is_none());
        assert!(gaussian_kernel(3, 0.0).is_none());
        assert!(gaussian_kernel(3, f64::NAN).is_none());

        let kernel = gaussian_kernel(5, 1.0).unwrap();
        assert_eq!(kernel.len(), 5);
        assert!((kernel.iter().sum::<f64>() - 1.0_f64).abs() < 1e-12_f64);
        let first = kernel.first().copied().unwrap();
        let last = kernel.last().copied().unwrap();
        assert!((first - last).abs() < 1e-12_f64);

        assert_eq!(
            gaussian_filter_1d(&[1.0_f64, 2.0_f64, 3.0_f64], 4, 1.0, EdgeMode::Zeros),
            Vec::<f64>::new()
        );
        let smoothed = gaussian_filter_1d(
            &[1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64],
            3,
            1.0,
            EdgeMode::Mirror,
        );
        assert_eq!(smoothed.len(), 5);
        for val in smoothed {
            assert!((val - 1.0_f64).abs() < 1e-12_f64);
        }
    }
}
