//! Multiplicative Maximum-Likelihood Expectation-Maximization (ML-EM) deconvolution.
//!
//! Uses the row-source response convention where row `j` of [`CsrMatrix`]
//! stores the normalized detector response to a mono-energetic photon at source
//! channel `j`, so forward projection computes `R^T * x` and back-projection
//! computes `R * ratio`.

use ndarray::Array1;
use rayon::prelude::*;

use super::csr::CsrMatrix;

/// Positive floor added to denominators to prevent division by zero.
pub const EPSILON: f64 = 1e-12;

/// Conversion factor from Gaussian standard deviation `sigma` to FWHM (`2 * sqrt(2 * ln(2))`).
pub const FWHM_C: f64 = 2.354_820_045_030_949_3;

/// Minimum row count at which forward/backward projections parallelize via Rayon.
pub const PARALLEL_ROW_THRESHOLD: usize = 512;

/// Forward projection: `out = Rᵀ * x`.
///
/// In `LuRaCs`'s response-matrix convention (shared by `process_matrix` and
/// `build_gaussian_response`), row `j` of `matrix` stores the normalised
/// detector response to a mono-energetic photon at source channel `j`.
/// Forward projection therefore scatters each source channel `x[j]` across the
/// measured channels `idx` listed in row `j`: `out[idx] += x[j] * R[j, idx]`.
fn forward(matrix: &CsrMatrix, x: &Array1<f64>, out: &mut Array1<f64>) {
    assert_eq!(x.len(), matrix.nrows());
    assert_eq!(out.len(), matrix.ncols());

    if matrix.nrows() >= PARALLEL_ROW_THRESHOLD {
        let ncols = matrix.ncols();

        // NOTE: Per-thread accumulators avoid atomic contention during R^T scatter.
        let result = (0..matrix.nrows())
            .into_par_iter()
            .fold(
                || vec![0.0; ncols],
                |mut local, row| {
                    let value = x[row];

                    if value != 0.0 {
                        for idx in matrix.offsets[row]..matrix.offsets[row + 1] {
                            let col = matrix.indices[idx];

                            local[col] = matrix.values[idx].mul_add(value, local[col]);
                        }
                    }

                    local
                },
            )
            .reduce(
                || vec![0.0; ncols],
                |mut a, b| {
                    for (x, y) in a.iter_mut().zip(b) {
                        *x += y;
                    }
                    a
                },
            );

        out.as_slice_mut()
            .expect("output must be contiguous")
            .copy_from_slice(&result);
    } else {
        out.fill(0.0);

        for row in 0..matrix.nrows() {
            let value = x[row];

            if value == 0.0 {
                continue;
            }

            for idx in matrix.offsets[row]..matrix.offsets[row + 1] {
                let col = matrix.indices[idx];

                out[col] = matrix.values[idx].mul_add(value, out[col]);
            }
        }
    }
}

/// Backward projection: `out = R * ratio`.
///
/// Gathers the measured-space ratio vector back into each source channel `row`
/// via the dot product of row `row` with `ratio`:
/// `out[row] = sum_k R[row, col_k] * ratio[col_k]`.
fn backward(matrix: &CsrMatrix, ratio: &Array1<f64>, out: &mut Array1<f64>) {
    assert_eq!(ratio.len(), matrix.ncols());
    assert_eq!(out.len(), matrix.nrows());

    let row_dot = |row: usize| {
        let mut sum = 0.0;

        for idx in matrix.offsets[row]..matrix.offsets[row + 1] {
            sum = matrix.values[idx].mul_add(ratio[matrix.indices[idx]], sum);
        }

        sum
    };

    if matrix.nrows() >= PARALLEL_ROW_THRESHOLD {
        out.as_slice_mut()
            .expect("output must be contiguous")
            .par_iter_mut()
            .enumerate()
            .for_each(|(row, value)| *value = row_dot(row));
    } else {
        for row in 0..matrix.nrows() {
            out[row] = row_dot(row);
        }
    }
}

/// Configuration parameters for [`ml_em`] and [`super::richardson_lucy::richardson_lucy`].
#[derive(Clone, Debug)]
pub struct MlEmOptions {
    /// Number of multiplicative ML-EM iterations to execute (default: `30`).
    pub iterations: usize,
}

impl Default for MlEmOptions {
    fn default() -> Self {
        Self { iterations: 30 }
    }
}

/// Performs multiplicative ML-EM deconvolution of a measured spectrum `y`.
///
/// Updates `x <- x * (R * (y / (R^T * x + EPSILON))) / max(sensitivity, EPSILON)`
/// for `opts.iterations` steps starting from a uniform `x = 1` estimate.
///
/// # Panics
///
/// Panics if `matrix` is not square (`nrows == ncols == y.len()`) or if
/// `sensitivity.len() != y.len()`.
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

    let mut x = Array1::ones(n);
    let mut estimate = Array1::zeros(n);
    let mut ratio = Array1::zeros(n);
    let mut correction = Array1::zeros(n);

    for _ in 0..opts.iterations {
        forward(matrix, &x, &mut estimate);

        // NOTE: EPSILON prevents 0/0 when empty channels have est == 0 or sensitivity == 0.
        for ((r, &yi), &est) in ratio.iter_mut().zip(y.iter()).zip(estimate.iter()) {
            *r = yi / (est + EPSILON);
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
    fn test_ml_em_serial_and_parallel_identity() {
        let opts = MlEmOptions::default();
        assert_eq!(opts.iterations, 30);

        // Small serial case (n = 4 < 512)
        let n_small = 4;
        let csr_small =
            CsrMatrix::from_parts(vec![0, 1, 2, 3, 4], vec![0, 1, 2, 3], vec![1.0; 4], n_small);
        let y_small = Array1::from_vec(vec![0.0, 10.0, 20.0, 0.0]);
        let sens_small = Array1::ones(n_small);
        let x_small = ml_em(
            &y_small,
            &csr_small,
            &sens_small,
            &MlEmOptions { iterations: 5 },
        );
        assert!((x_small[1] - 10.0).abs() < 1e-6);
        assert!((x_small[2] - 20.0).abs() < 1e-6);

        // Large parallel case (n = 512 >= PARALLEL_ROW_THRESHOLD)
        let n_big = PARALLEL_ROW_THRESHOLD;
        let offsets: Vec<usize> = (0..=n_big).collect();
        let indices: Vec<usize> = (0..n_big).collect();
        let values = vec![1.0; n_big];
        let csr_big = CsrMatrix::from_parts(offsets, indices, values, n_big);
        let mut y_big = Array1::zeros(n_big);
        y_big[100] = 50.0;
        let sens_big = Array1::ones(n_big);
        let x_big = ml_em(&y_big, &csr_big, &sens_big, &MlEmOptions { iterations: 2 });
        assert!((x_big[100] - 50.0).abs() < 1e-6);
    }

    #[test]
    fn test_ml_em_asymmetric_lower_triangular_compton_response() {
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
        let values = vec![1.0, 0.3, 0.7, 0.2, 0.2, 0.6, 0.15, 0.15, 0.2, 0.5];
        let csr = CsrMatrix::from_parts(offsets, indices, values, n);

        // True source: 1000 counts purely at high-energy channel 3.
        let x_true = Array1::from_vec(vec![0.0, 0.0, 0.0, 1000.0]);
        let mut y_measured = Array1::zeros(n);
        forward(&csr, &x_true, &mut y_measured);
        assert!((y_measured[0] - 150.0).abs() < 1e-9);
        assert!((y_measured[1] - 150.0).abs() < 1e-9);
        assert!((y_measured[2] - 200.0).abs() < 1e-9);
        assert!((y_measured[3] - 500.0).abs() < 1e-9);

        let sens = Array1::ones(n);
        let x_rec = ml_em(&y_measured, &csr, &sens, &MlEmOptions { iterations: 500 });
        assert!(
            (x_rec[3] - 1000.0).abs() < 3.0,
            "high-energy photopeak should recover ~1000 counts, got {x_rec:?}"
        );
        assert!(
            x_rec[0] < 1.0 && x_rec[1] < 1.0 && x_rec[2] < 2.0,
            "Compton continuum should collapse back into channel 3, got {x_rec:?}"
        );
    }
}
