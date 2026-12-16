use ndarray::{Array1, Array2};
use rayon::prelude::*;

use super::csr::{CsrMatrix, PARALLEL_ROW_THRESHOLD};
use super::ml_em::{FWHM_C, MlEmOptions, ml_em};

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
    assert_eq!(sigma.len(), n);

    let mut matrix = Array2::<f64>::zeros((n, n));

    if n == 0 {
        return matrix;
    }

    let fill_row = |i: usize, row: &mut [f64]| {
        let energy = axis[i];
        let s = sigma[i];

        // A zero-width Gaussian becomes a discrete identity contribution.
        if s <= 0.0 {
            row[i] = 1.0;
            return;
        }

        let min = nsigma.mul_add(-s, energy);
        let max = nsigma.mul_add(s, energy);

        // Find the Gaussian support in the sorted axis.
        let low = axis.partition_point(|&v| v < min);
        let high = axis.partition_point(|&v| v <= max);

        let mut norm = 0.0;

        for &value in &axis[low..high] {
            let t = (value - energy) / s;
            norm += (-0.5 * t * t).exp();
        }

        if norm <= 0.0 {
            row[i] = 1.0;
            return;
        }

        for j in low..high {
            let t = (axis[j] - energy) / s;
            row[j] = (-0.5 * t * t).exp() / norm;
        }
    };

    let flat = matrix.as_slice_mut().expect("matrix must be contiguous");

    if n >= PARALLEL_ROW_THRESHOLD {
        flat.par_chunks_mut(n)
            .enumerate()
            .for_each(|(i, row)| fill_row(i, row));
    } else {
        for i in 0..n {
            fill_row(i, &mut flat[i * n..(i + 1) * n]);
        }
    }

    matrix
}

// =============================================================================
// Gaussian response
// =============================================================================

#[inline]
fn get_sigma(k: f64, energy: f64) -> f64 {
    k * energy.sqrt() / FWHM_C
}

// =============================================================================
// Richardson–Lucy
// =============================================================================

/// Richardson–Lucy with a Gaussian PSF whose per-row sigma
/// depends on the source energy.
///
/// Builds a sparse Gaussian response matrix truncated at `±5 sigma` with
/// `sigma(E) = k * sqrt(E) / FWHM_C` (from `FWHM(E) / E = k / sqrt(E)`),
/// then delegates to [`ml_em`].
///
/// # Panics
///
/// Panics if `x_axis.len() < y.len()`, `sensitivity.len() != y.len()`, or
/// `x_axis` is not contiguous in memory.
pub fn richardson_lucy(
    x_axis: &Array1<f64>,
    y: &Array1<f64>,
    k: f64,
    sensitivity: &Array1<f64>,
    opts: &MlEmOptions,
) -> Array1<f64> {
    let n = y.len();

    assert!(x_axis.len() >= n, "x_axis must be at least as long as y");
    assert_eq!(sensitivity.len(), n, "sensitivity length mismatch");

    tracing::debug!(
        channels = n,
        k,
        iterations = opts.iterations,
        "Running Richardson-Lucy deconvolution"
    );

    let axis = x_axis.slice(ndarray::s![..n]);

    let sigma = Array1::from_iter(axis.iter().map(|&energy| get_sigma(k, energy)));

    let matrix = build_gaussian_response(
        axis.as_slice().expect("axis must be contiguous"),
        sigma.as_slice().expect("sigma must be contiguous"),
        5.0,
    );

    ml_em(y, &matrix, sensitivity, opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_richardson_lucy_gaussian_deconvolution() {
        let n = 32;
        let x_axis = Array1::from_iter((0..n).map(|i| (i + 1) as f64 * 10.0));
        let mut y = Array1::zeros(n);
        y[15] = 100.0;
        y[14] = 40.0;
        y[16] = 40.0;
        let sens = Array1::ones(n);
        let opts = MlEmOptions { iterations: 10 };

        let deconv = richardson_lucy(&x_axis, &y, 0.01, &sens, &opts);
        assert_eq!(deconv.len(), n);
        assert!(deconv[15] > deconv[0]);

        // Empty (n == 0) & zero-sigma (k == 0.0)
        let empty = Array1::zeros(0);
        assert_eq!(
            richardson_lucy(&empty, &empty, 0.01, &empty, &opts).len(),
            0
        );
        let zero_k = richardson_lucy(&x_axis, &y, 0.0, &sens, &MlEmOptions { iterations: 2 });
        assert!((zero_k[15] - 100.0).abs() < 1e-6);

        // Parallel branch (n >= PARALLEL_ROW_THRESHOLD)
        let n_big = PARALLEL_ROW_THRESHOLD;
        let x_big = Array1::from_iter((0..n_big).map(|i| (i + 1) as f64 * 10.0));
        let mut y_big = Array1::zeros(n_big);
        y_big[200] = 50.0;
        let sens_big = Array1::ones(n_big);
        let deconv_big = richardson_lucy(
            &x_big,
            &y_big,
            0.01,
            &sens_big,
            &MlEmOptions { iterations: 2 },
        );
        assert_eq!(deconv_big.len(), n_big);
    }

    #[test]
    fn get_sigma_follows_sqrt_energy_resolution_model() {
        // For R(E) = k / sqrt(E), FWHM(E) = k * sqrt(E), so sigma(E) = k * sqrt(E) / FWHM_C.
        let s = get_sigma(FWHM_C, 100.0);
        assert!((s - 10.0).abs() < 1e-12, "expected 10.0, got {s}");
    }
}
