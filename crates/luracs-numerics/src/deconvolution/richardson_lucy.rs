//! Energy-dependent Gaussian Richardson–Lucy deconvolution backed by [`ml_em`].

use std::borrow::Cow;

use ndarray::{Array1, Array2};
use rayon::prelude::*;

use super::csr::CsrMatrix;
use super::ml_em::{FWHM_C, MlEmOptions, PARALLEL_ROW_THRESHOLD, ml_em};

/// Build a sparse Gaussian response matrix.
fn build_gaussian_response(axis: &[f64], sigma: &[f64], nsigma: f64) -> CsrMatrix {
    CsrMatrix::from_dense(&build_gaussian_response_dense(axis, sigma, nsigma))
}

/// Build a row-normalized Gaussian response matrix.
///
/// Each row is centered on its corresponding axis value and truncated
/// at `nsigma * sigma[i]`.
fn build_gaussian_response_dense(axis: &[f64], sigma: &[f64], nsigma: f64) -> Array2<f64> {
    let n = axis.len();
    assert_eq!(sigma.len(), n, "sigma length must match axis length");

    let mut matrix = Array2::<f64>::zeros((n, n));

    if n == 0 {
        return matrix;
    }

    let fill_row = |row_idx: usize, row: &mut [f64]| {
        let energy = axis.get(row_idx).copied().unwrap_or(0.0_f64);
        let width = sigma.get(row_idx).copied().unwrap_or(0.0_f64);

        // NOTE: A non-positive width collapses to a discrete delta (identity row).
        if width <= 0.0_f64 {
            if let Some(diag) = row.get_mut(row_idx) {
                *diag = 1.0_f64;
            }
            return;
        }

        let min = nsigma.mul_add(-width, energy);
        let max = nsigma.mul_add(width, energy);

        // INVARIANT: `axis` is sorted ascending, so `partition_point` brackets the
        // `±nsigma * sigma` Gaussian support in O(log n).
        let low = axis.partition_point(|&val| val < min);
        let high = axis.partition_point(|&val| val <= max);

        let Some(axis_win) = axis.get(low..high) else {
            return;
        };

        let mut norm = 0.0_f64;
        for &value in axis_win {
            let scaled = (value - energy) / width;
            norm += (-0.5 * scaled * scaled).exp();
        }

        if norm <= 0.0_f64 {
            if let Some(diag) = row.get_mut(row_idx) {
                *diag = 1.0_f64;
            }
            return;
        }

        if let Some(row_win) = row.get_mut(low..high) {
            for (cell, &value) in row_win.iter_mut().zip(axis_win.iter()) {
                let scaled = (value - energy) / width;
                *cell = (-0.5 * scaled * scaled).exp() / norm;
            }
        }
    };

    if let Some(flat) = matrix.as_slice_mut() {
        if n >= PARALLEL_ROW_THRESHOLD {
            flat.par_chunks_mut(n)
                .enumerate()
                .for_each(|(row_idx, row)| fill_row(row_idx, row));
        } else {
            for (row_idx, row) in flat.chunks_mut(n).enumerate() {
                fill_row(row_idx, row);
            }
        }
    }

    matrix
}

#[inline]
fn get_sigma(scale: f64, energy: f64) -> f64 {
    scale * energy.sqrt() / FWHM_C
}

/// Runs Richardson–Lucy deconvolution with an energy-dependent Gaussian PSF.
///
/// Builds a sparse Gaussian response matrix truncated at `±5 sigma` with
/// `sigma(E) = scale * sqrt(E) / FWHM_C` (from `FWHM(E) / E = scale / sqrt(E)`),
/// then delegates to [`ml_em`].
///
/// # Panics
///
/// Panics if `x_axis.len() < y.len()` or `sensitivity.len() != y.len()`.
#[must_use]
pub fn richardson_lucy(
    x_axis: &Array1<f64>,
    y: &Array1<f64>,
    scale: f64,
    sensitivity: &Array1<f64>,
    opts: &MlEmOptions,
) -> Array1<f64> {
    let n = y.len();

    assert!(x_axis.len() >= n, "x_axis must be at least as long as y");
    assert_eq!(sensitivity.len(), n, "sensitivity length mismatch");

    tracing::debug!(
        channels = n,
        scale,
        iterations = opts.iterations,
        "Running Richardson-Lucy deconvolution"
    );

    let axis = x_axis.slice(ndarray::s![..n]);
    let axis_slice: Cow<'_, [f64]> = axis
        .as_slice()
        .map_or_else(|| Cow::Owned(axis.to_vec()), Cow::Borrowed);
    let sigma: Vec<f64> = axis_slice
        .iter()
        .map(|&energy| get_sigma(scale, energy))
        .collect();

    // NOTE: Truncating the Gaussian PSF at ±5 sigma retains >99.99994% of the
    // kernel mass while keeping the response matrix banded and sparse.
    let matrix = build_gaussian_response(&axis_slice, &sigma, 5.0);

    ml_em(y, &matrix, sensitivity, opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_sigma_follows_sqrt_energy_resolution_model() {
        // For R(E) = k / sqrt(E), FWHM(E) = k * sqrt(E), so sigma(E) = k * sqrt(E) / FWHM_C.
        let sigma = get_sigma(FWHM_C, 100.0);
        assert!(
            (sigma - 10.0).abs() < 1e-12_f64,
            "expected 10.0, got {sigma}"
        );
    }

    #[test]
    fn richardson_lucy_gaussian_deconvolution() {
        let n = 32_u32;
        let x_axis = Array1::from_iter((0_u32..n).map(|idx| f64::from(idx + 1) * 10.0_f64));
        let mut y = Array1::zeros(n as usize);
        *y.get_mut(15).unwrap() = 100.0_f64;
        *y.get_mut(14).unwrap() = 40.0_f64;
        *y.get_mut(16).unwrap() = 40.0_f64;
        let sens = Array1::ones(n as usize);
        let opts = MlEmOptions {
            iterations: 10,
            ..MlEmOptions::default()
        };

        let deconv = richardson_lucy(&x_axis, &y, 0.01, &sens, &opts);
        assert_eq!(deconv.len(), n as usize);
        assert!(deconv.get(15).copied().unwrap() > deconv.first().copied().unwrap());

        // Empty (n == 0) & zero-sigma (k == 0.0)
        let empty = Array1::zeros(0);
        assert_eq!(
            richardson_lucy(&empty, &empty, 0.01, &empty, &opts).len(),
            0
        );
        let zero_k = richardson_lucy(
            &x_axis,
            &y,
            0.0,
            &sens,
            &MlEmOptions {
                iterations: 2,
                ..MlEmOptions::default()
            },
        );
        assert!((zero_k.get(15).copied().unwrap() - 100.0).abs() < 1e-6_f64);

        // Overflow bin masking makes RL invariant to a saturated last channel.
        let mut y_overflow = y.clone();
        *y_overflow.get_mut(n as usize - 1).unwrap() = 1e6_f64;
        let opts_masked = MlEmOptions {
            iterations: 10,
            mask_overflow_bin: true,
        };
        let d_clean = richardson_lucy(&x_axis, &y, 0.01, &sens, &opts_masked);
        let d_overflow = richardson_lucy(&x_axis, &y_overflow, 0.01, &sens, &opts_masked);
        for (&clean, &ovf) in d_clean.iter().zip(d_overflow.iter()) {
            assert!((clean - ovf).abs() < 1e-12_f64);
        }

        // Parallel branch (n >= PARALLEL_ROW_THRESHOLD)
        let n_big = u32::try_from(PARALLEL_ROW_THRESHOLD).unwrap();
        let x_big = Array1::from_iter((0_u32..n_big).map(|idx| f64::from(idx + 1) * 10.0_f64));
        let mut y_big = Array1::zeros(PARALLEL_ROW_THRESHOLD);
        *y_big.get_mut(200).unwrap() = 50.0_f64;
        let sens_big = Array1::ones(PARALLEL_ROW_THRESHOLD);
        let deconv_big = richardson_lucy(
            &x_big,
            &y_big,
            0.01,
            &sens_big,
            &MlEmOptions {
                iterations: 2,
                ..MlEmOptions::default()
            },
        );
        assert_eq!(deconv_big.len(), PARALLEL_ROW_THRESHOLD);
    }
}
