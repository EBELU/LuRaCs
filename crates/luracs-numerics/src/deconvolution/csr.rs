//! Compressed Sparse Row (CSR) matrix storage for detector response operators.

use ndarray::Array2;

/// Absolute magnitude cutoff below which dense entries are dropped during CSR conversion.
pub const SPARSE_CUTOFF: f64 = 1e-12;

/// Sparse matrix in Compressed Sparse Row (CSR) format.
///
/// Row `i` spans `offsets[i]..offsets[i + 1]` in [`Self::indices`] and [`Self::values`].
#[derive(Clone, Debug)]
pub struct CsrMatrix {
    /// Column indices for each stored non-zero entry (`0..ncols`).
    pub indices: Vec<usize>,
    ncols: usize,
    nrows: usize,
    /// Row pointer array of length `nrows + 1`, starting at `0` and ending at `nnz`.
    pub offsets: Vec<usize>,
    /// Numerical values corresponding to [`Self::indices`].
    pub values: Vec<f64>,
}

impl CsrMatrix {
    /// Constructs a CSR matrix from a dense 2-D array, dropping entries with `|v| <= SPARSE_CUTOFF`.
    #[must_use]
    pub fn from_dense(dense: &Array2<f64>) -> Self {
        let (nrows, ncols) = dense.dim();

        let mut offsets = Vec::with_capacity(nrows.saturating_add(1));
        let mut indices = Vec::new();
        let mut values = Vec::new();

        offsets.push(0);

        for row in dense.rows() {
            for (col, &value) in row.iter().enumerate() {
                if value.abs() > SPARSE_CUTOFF {
                    indices.push(col);
                    values.push(value);
                }
            }

            offsets.push(values.len());
        }

        Self {
            indices,
            ncols,
            nrows,
            offsets,
            values,
        }
    }

    /// Constructs a validated CSR matrix from raw buffers, inferring `nrows = offsets.len() - 1`.
    ///
    /// # Panics
    ///
    /// Panics if `offsets.len() < 2` or if the buffers violate any CSR structural
    /// invariant checked by [`Self::new`].
    #[must_use]
    pub fn from_parts(
        offsets: Vec<usize>,
        indices: Vec<usize>,
        values: Vec<f64>,
        ncols: usize,
    ) -> Self {
        assert!(
            offsets.len() >= 2,
            "CSR offsets must contain at least two entries"
        );

        let nrows = offsets.len().saturating_sub(1);

        assert_eq!(
            offsets.len(),
            nrows.saturating_add(1),
            "invalid CSR matrix: offsets length must be nrows + 1"
        );
        assert_eq!(
            indices.len(),
            values.len(),
            "invalid CSR matrix: indices and values must have the same length"
        );
        assert!(
            offsets.first() == Some(&0) && offsets.last() == Some(&values.len()),
            "invalid CSR matrix: offsets must start at 0 and end at nnz"
        );
        assert!(
            offsets.is_sorted(),
            "invalid CSR matrix: offsets must be non-decreasing"
        );
        assert!(
            indices.iter().all(|&col| col < ncols),
            "invalid CSR matrix: column index out of bounds"
        );

        Self {
            indices,
            ncols,
            nrows,
            offsets,
            values,
        }
    }

    /// Returns the number of columns in the matrix.
    #[inline]
    #[must_use]
    pub const fn ncols(&self) -> usize {
        self.ncols
    }

    /// Constructs a CSR matrix after validating all structural invariants.
    ///
    /// # Errors
    ///
    /// Returns a static error message if:
    /// - `offsets.len() != nrows + 1`
    /// - `indices.len() != values.len()`
    /// - `offsets[0] != 0` or `offsets[nrows] != values.len()`
    /// - `offsets` is not monotonically non-decreasing
    /// - any column index in `indices` is `>= ncols`
    pub fn new(
        offsets: Vec<usize>,
        indices: Vec<usize>,
        values: Vec<f64>,
        nrows: usize,
        ncols: usize,
    ) -> Result<Self, &'static str> {
        // INVARIANT: Valid CSR requires `offsets.len() == nrows + 1`, `offsets[0] == 0`,
        // `offsets[nrows] == nnz`, monotone `offsets`, and every `col < ncols`.
        if offsets.len() != nrows.saturating_add(1) {
            return Err("offsets length must be nrows + 1");
        }

        if indices.len() != values.len() {
            return Err("indices and values must have the same length");
        }

        if offsets.first() != Some(&0) || offsets.last() != Some(&values.len()) {
            return Err("offsets must start at 0 and end at nnz");
        }

        if !offsets.is_sorted() {
            return Err("offsets must be non-decreasing");
        }

        if indices.iter().any(|&col| col >= ncols) {
            return Err("column index out of bounds");
        }

        Ok(Self {
            indices,
            ncols,
            nrows,
            offsets,
            values,
        })
    }

    /// Returns the number of stored non-zero entries (`nnz`).
    #[inline]
    #[must_use]
    pub const fn nnz(&self) -> usize {
        self.values.len()
    }

    /// Returns the number of rows in the matrix.
    #[inline]
    #[must_use]
    pub const fn nrows(&self) -> usize {
        self.nrows
    }

    /// Returns `(indices, values)` slices for `row`, or empty slices if out of range.
    #[inline]
    pub(super) fn row_entries(&self, row: usize) -> (&[usize], &[f64]) {
        let Some(&start) = self.offsets.get(row) else {
            return (&[], &[]);
        };
        let Some(&end) = self.offsets.get(row.saturating_add(1)) else {
            return (&[], &[]);
        };
        let cols = self.indices.get(start..end).unwrap_or_default();
        let vals = self.values.get(start..end).unwrap_or_default();
        (cols, vals)
    }

    /// Converts CSR buffers to `(i64, i32, f64)` tuples for external serialization formats.
    #[must_use]
    pub fn to_i64_i32(&self) -> (Vec<i64>, Vec<i32>, Vec<f64>) {
        (
            self.offsets
                .iter()
                .map(|&val| i64::try_from(val).unwrap_or(i64::MAX))
                .collect(),
            self.indices
                .iter()
                .map(|&val| i32::try_from(val).unwrap_or(i32::MAX))
                .collect(),
            self.values.clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csr_matrix_construction_validation_and_conversions() {
        let mat = CsrMatrix::from_parts(vec![0, 1, 2], vec![0, 1], vec![2.0_f64, 3.0_f64], 2);
        assert_eq!(mat.nrows(), 2);
        assert_eq!(mat.ncols(), 2);
        assert_eq!(mat.nnz(), 2);
        let (offs, idxs, vals) = mat.to_i64_i32();
        assert_eq!(offs, vec![0, 1, 2]);
        assert_eq!(idxs, vec![0_i32, 1_i32]);
        assert_eq!(vals, vec![2.0_f64, 3.0_f64]);

        let dense =
            Array2::from_shape_vec((2, 2), vec![1.0_f64, 0.0_f64, 0.0_f64, 4.0_f64]).unwrap();
        let from_d = CsrMatrix::from_dense(&dense);
        assert_eq!(from_d.nnz(), 2);

        // Validation errors
        let _ = CsrMatrix::new(vec![0], vec![], vec![], 1, 1).unwrap_err();
        let _ = CsrMatrix::new(vec![0, 1], vec![0], vec![], 1, 1).unwrap_err();
        let _ = CsrMatrix::new(vec![1, 1], vec![], vec![], 1, 1).unwrap_err();
        let _ = CsrMatrix::new(vec![0, 2, 1], vec![0], vec![1.0_f64], 2, 2).unwrap_err();
        let _ = CsrMatrix::new(vec![0, 1], vec![5], vec![1.0_f64], 1, 2).unwrap_err();
    }
}
