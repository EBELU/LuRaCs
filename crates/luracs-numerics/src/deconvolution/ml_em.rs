//! Maximum-Likelihood Expectation-Maximization (ML-EM) spectrum deconvolution.
//!
//! Operates on sparse [`CsrMatrix`] response operators where row `j` stores the
//! normalized detector response to a mono-energetic photon at source channel `j`.

use ndarray::Array1;
use rayon::prelude::*;

use super::csr::CsrMatrix;

/// Denominator floor preventing division by zero in multiplicative ML-EM updates.
pub const EPSILON: f64 = 1e-12;

/// Conversion factor from Gaussian standard deviation `sigma` to FWHM (`2 * sqrt(2 * ln 2)`).
pub const FWHM_C: f64 = 2.354_820_045_030_949_3;

/// Minimum row count at which forward and backward projections run in parallel via Rayon.
pub const PARALLEL_ROW_THRESHOLD: usize = 512;

/// Configuration options for [`ml_em`] and [`super::richardson_lucy::richardson_lucy`].
#[derive(Clone, Copy, Debug)]
pub struct MlEmOptions {
    /// Number of multiplicative ML-EM iterations to execute (default: `30`).
    pub iterations: usize,
}

impl Default for MlEmOptions {
    fn default() -> Self {
        Self { iterations: 30 }
    }
}

/// Computes backward projection `out = R * ratio`, gathering measured-space ratios into source channels.
fn backward(matrix: &CsrMatrix, ratio: &Array1<f64>, out: &mut Array1<f64>) {
    assert_eq!(
        ratio.len(),
        matrix.ncols(),
        "ratio length must match matrix columns"
    );
    assert_eq!(
        out.len(),
        matrix.nrows(),
        "output length must match matrix rows"
    );

    let row_dot = |row: usize| {
        let (cols, vals) = matrix.row_entries(row);
        let mut sum = 0.0_f64;

        for (&col, &val) in cols.iter().zip(vals.iter()) {
            if let Some(&ratio_val) = ratio.get(col) {
                sum = val.mul_add(ratio_val, sum);
            }
        }

        sum
    };

    if matrix.nrows() >= PARALLEL_ROW_THRESHOLD
        && let Some(out_slice) = out.as_slice_mut()
    {
        out_slice
            .par_iter_mut()
            .enumerate()
            .for_each(|(row, value)| *value = row_dot(row));
    } else {
        for (row, value) in out.iter_mut().enumerate() {
            *value = row_dot(row);
        }
    }
}

/// Computes forward projection `out = R^T * x`, scattering source channels across measured channels.
///
/// Row `j` of `matrix` stores the normalized detector response to a mono-energetic
/// photon at source channel `j`, so `out[col] += x[j] * R[j, col]`.
fn forward(matrix: &CsrMatrix, source: &Array1<f64>, out: &mut Array1<f64>) {
    assert_eq!(
        source.len(),
        matrix.nrows(),
        "source length must match matrix rows"
    );
    assert_eq!(
        out.len(),
        matrix.ncols(),
        "output length must match matrix columns"
    );

    if matrix.nrows() >= PARALLEL_ROW_THRESHOLD
        && let Some(out_slice) = out.as_slice_mut()
    {
        let ncols = matrix.ncols();

        let result = (0..matrix.nrows())
            .into_par_iter()
            .fold(
                || vec![0.0_f64; ncols],
                |mut local, row| {
                    let value = source.get(row).copied().unwrap_or(0.0_f64);

                    if value != 0.0_f64 {
                        let (cols, vals) = matrix.row_entries(row);
                        for (&col, &entry) in cols.iter().zip(vals.iter()) {
                            if let Some(acc) = local.get_mut(col) {
                                *acc = entry.mul_add(value, *acc);
                            }
                        }
                    }

                    local
                },
            )
            .reduce(
                || vec![0.0_f64; ncols],
                |mut lhs, rhs| {
                    for (acc, val) in lhs.iter_mut().zip(rhs) {
                        *acc += val;
                    }
                    lhs
                },
            );

        out_slice.copy_from_slice(&result);
    } else {
        out.fill(0.0_f64);

        for row in 0..matrix.nrows() {
            let value = source.get(row).copied().unwrap_or(0.0_f64);

            if value == 0.0_f64 {
                continue;
            }

            let (cols, vals) = matrix.row_entries(row);
            for (&col, &entry) in cols.iter().zip(vals.iter()) {
                if let Some(acc) = out.get_mut(col) {
                    *acc = entry.mul_add(value, *acc);
                }
            }
        }
    }
}

/// Runs multiplicative ML-EM deconvolution on measured counts `y`.
///
/// `matrix` must be square (`n × n`) with row `j` holding the detector response
/// for source channel `j`, and `sensitivity` must have length `n`.
///
/// # Panics
///
/// Panics if `matrix` is not `y.len() × y.len()` or if `sensitivity.len() != y.len()`.
#[must_use]
pub fn ml_em(
    y: &Array1<f64>,
    matrix: &CsrMatrix,
    sensitivity: &Array1<f64>,
    opts: &MlEmOptions,
) -> Array1<f64> {
    let n = y.len();

    assert_eq!(matrix.nrows(), n, "matrix rows must match data length");
    assert_eq!(matrix.ncols(), n, "matrix must be square");
    assert_eq!(sensitivity.len(), n, "sensitivity length mismatch");

    tracing::debug!(
        channels = n,
        iterations = opts.iterations,
        "Running ML-EM deconvolution"
    );

    // INVARIANT: Initializing `x = 1` with non-negative `y`, `matrix`, and `EPSILON`-floored
    // denominators preserves non-negativity across all multiplicative ML-EM iterations.
    let mut x = Array1::ones(n);
    let mut estimate = Array1::zeros(n);
    let mut ratio = Array1::zeros(n);
    let mut correction = Array1::zeros(n);

    for _ in 0..opts.iterations {
        forward(matrix, &x, &mut estimate);

        for ((ratio_val, &yi), &est) in ratio.iter_mut().zip(y.iter()).zip(estimate.iter()) {
            *ratio_val = yi / (est + EPSILON);
        }

        backward(matrix, &ratio, &mut correction);

        for ((xi, &ci), &si) in x.iter_mut().zip(correction.iter()).zip(sensitivity.iter()) {
            *xi *= ci / si.max(EPSILON);
        }
    }

    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ml_em_asymmetric_lower_triangular_compton_response() {
        // Row j is the normalised detector response for a photon at source channel j.
        // A high-energy photon at channel 3 deposits 50% in its photopeak (col 3)
        // and 50% into a lower-energy Compton continuum (cols 0, 1, 2).
        // With a transposed forward/backward operator, ML-EM would push counts down
        // into low channels and crush channel 3 toward 0.
        let n = 4;
        let offsets = vec![0, 1, 3, 6, 10];
        let indices = vec![
            0, // row 0: 100% at col 0
            0, 1, // row 1: 30% col 0, 70% col 1
            0, 1, 2, // row 2: 20% col 0, 20% col 1, 60% col 2
            0, 1, 2, 3, // row 3: 15% col 0, 15% col 1, 20% col 2, 50% col 3
        ];
        let values = vec![
            1.0_f64, 0.3_f64, 0.7_f64, 0.2_f64, 0.2_f64, 0.6_f64, 0.15_f64, 0.15_f64, 0.2_f64,
            0.5_f64,
        ];
        let csr = CsrMatrix::from_parts(offsets, indices, values, n);

        // True source: 1000 counts purely at high-energy channel 3.
        let x_true = Array1::from_vec(vec![0.0_f64, 0.0_f64, 0.0_f64, 1_000.0_f64]);
        let mut y_measured = Array1::zeros(n);
        forward(&csr, &x_true, &mut y_measured);
        assert!((y_measured.get(0).copied().unwrap() - 150.0).abs() < 1e-9_f64);
        assert!((y_measured.get(1).copied().unwrap() - 150.0).abs() < 1e-9_f64);
        assert!((y_measured.get(2).copied().unwrap() - 200.0).abs() < 1e-9_f64);
        assert!((y_measured.get(3).copied().unwrap() - 500.0).abs() < 1e-9_f64);

        let sens = Array1::ones(n);
        let x_rec = ml_em(&y_measured, &csr, &sens, &MlEmOptions { iterations: 500 });
        assert!(
            (x_rec.get(3).copied().unwrap() - 1_000.0).abs() < 3.0_f64,
            "high-energy photopeak should recover ~1000 counts, got {x_rec:?}"
        );
        assert!(
            x_rec.get(0).copied().unwrap() < 1.0_f64
                && x_rec.get(1).copied().unwrap() < 1.0_f64
                && x_rec.get(2).copied().unwrap() < 2.0_f64,
            "Compton continuum should collapse back into channel 3, got {x_rec:?}"
        );
    }

    #[test]
    fn ml_em_serial_and_parallel_identity() {
        let opts = MlEmOptions::default();
        assert_eq!(opts.iterations, 30);

        // Small serial case (n = 4 < 512)
        let n_small = 4;
        let csr_small = CsrMatrix::from_parts(
            vec![0, 1, 2, 3, 4],
            vec![0, 1, 2, 3],
            vec![1.0_f64; 4],
            n_small,
        );
        let y_small = Array1::from_vec(vec![0.0_f64, 10.0_f64, 20.0_f64, 0.0_f64]);
        let sens_small = Array1::ones(n_small);
        let x_small = ml_em(
            &y_small,
            &csr_small,
            &sens_small,
            &MlEmOptions { iterations: 5 },
        );
        assert!((x_small.get(1).copied().unwrap() - 10.0).abs() < 1e-6_f64);
        assert!((x_small.get(2).copied().unwrap() - 20.0).abs() < 1e-6_f64);

        // Large parallel case (n = 512 >= PARALLEL_ROW_THRESHOLD)
        let n_big = PARALLEL_ROW_THRESHOLD;
        let offsets: Vec<usize> = (0..=n_big).collect();
        let indices: Vec<usize> = (0..n_big).collect();
        let values = vec![1.0_f64; n_big];
        let csr_big = CsrMatrix::from_parts(offsets, indices, values, n_big);
        let mut y_big = Array1::zeros(n_big);
        if let Some(cell) = y_big.get_mut(100) {
            *cell = 50.0_f64;
        }
        let sens_big = Array1::ones(n_big);
        let x_big = ml_em(&y_big, &csr_big, &sens_big, &MlEmOptions { iterations: 2 });
        assert!((x_big.get(100).copied().unwrap() - 50.0).abs() < 1e-6_f64);
    }
}
