//! Energy-dependent Gaussian Richardson–Lucy deconvolution backed by [`ml_em`].

use std::borrow::Cow;

use ndarray::Array1;
use rayon::prelude::*;

use super::csr::{CsrMatrix, SPARSE_CUTOFF};
use super::ml_em::{FWHM_C, MlEmOptions, PARALLEL_ROW_THRESHOLD, ml_em};

/// Build a row-normalized sparse Gaussian response matrix directly in CSR format
/// without allocating an $O(N^2)$ dense intermediate matrix.
///
/// Each row is centered on its corresponding axis value and truncated at `±nsigma * sigma[i]`.
fn build_gaussian_response(axis: &[f64], sigma: &[f64], nsigma: f64) -> CsrMatrix {
    let n = axis.len();
    assert_eq!(sigma.len(), n, "sigma length must match axis length");
    if n == 0 {
        return CsrMatrix::from_dense(&ndarray::Array2::zeros((0, 0)));
    }

    let build_row = |row_idx: usize| -> (Vec<usize>, Vec<f64>) {
        let energy = axis.get(row_idx).copied().unwrap_or(0.0_f64);
        let width = sigma.get(row_idx).copied().unwrap_or(0.0_f64);

        // NOTE: A non-positive width collapses to a discrete delta (identity row).
        if width <= 0.0_f64 {
            return (vec![row_idx], vec![1.0_f64]);
        }

        let min = nsigma.mul_add(-width, energy);
        let max = nsigma.mul_add(width, energy);

        // INVARIANT: `axis` is sorted ascending, so `partition_point` brackets the
        // `±nsigma * sigma` Gaussian support in O(log n).
        let low = axis.partition_point(|&val| val < min);
        let high = axis.partition_point(|&val| val <= max);
        let Some(axis_win) = axis.get(low..high) else {
            return (vec![row_idx], vec![1.0_f64]);
        };

        let inv_width = 1.0_f64 / width;
        let mut norm = 0.0_f64;
        for &value in axis_win {
            let scaled = (value - energy) * inv_width;
            norm += (-0.5_f64 * scaled * scaled).exp();
        }
        if norm <= 0.0_f64 {
            return (vec![row_idx], vec![1.0_f64]);
        }

        let inv_norm = 1.0_f64 / norm;
        let mut row_idx_buf = Vec::with_capacity(axis_win.len());
        let mut row_val_buf = Vec::with_capacity(axis_win.len());
        for (offset, &value) in axis_win.iter().enumerate() {
            let scaled = (value - energy) * inv_width;
            let weight = (-0.5_f64 * scaled * scaled).exp() * inv_norm;
            if weight.abs() > SPARSE_CUTOFF {
                row_idx_buf.push(low.saturating_add(offset));
                row_val_buf.push(weight);
            }
        }
        (row_idx_buf, row_val_buf)
    };

    let rows: Vec<(Vec<usize>, Vec<f64>)> = if n >= PARALLEL_ROW_THRESHOLD {
        (0..n).into_par_iter().map(build_row).collect()
    } else {
        (0..n).map(build_row).collect()
    };

    let total_nnz: usize = rows.iter().map(|(cols, _)| cols.len()).sum();
    let mut offsets = Vec::with_capacity(n.saturating_add(1));
    let mut indices = Vec::with_capacity(total_nnz);
    let mut values = Vec::with_capacity(total_nnz);
    offsets.push(0);
    for (cols, vals) in rows {
        indices.extend_from_slice(&cols);
        values.extend_from_slice(&vals);
        offsets.push(values.len());
    }

    CsrMatrix::from_parts(offsets, indices, values, n)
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
