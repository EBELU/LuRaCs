//! Energy-domain interpolation of pre-computed detector response matrices.
//!
//! Builds a sparse [`CsrMatrix`] by piecewise-linearly warping bracketing reference
//! response rows across physical feature regions (backscatter peak, Compton edge,
//! photopeak, and optional 511/1022 `keV` escape peaks) to a requested set of
//! incident photon energies.
//!
//! Invariants:
//! - `ref_e_axis` and `ref_indices` must be sorted ascending.
//! - Out-of-range `requested_indices` (`<= ref_indices[0]` or `> ref_indices[last]`)
//!   yield an empty CSR row.

use ndarray::Array2;
use rayon::prelude::*;

use super::csr::CsrMatrix;

/// Row count above which [`process_matrix`] interpolates rows in parallel via Rayon.
pub const PARALLEL_OUTER_THRESHOLD: usize = 32;

/// Sparsity filter threshold below which emitted response-matrix entries are dropped.
pub const SPARSITY_THRESHOLD: f64 = 1e-12;

/// Computes physical feature region boundaries (`keV`) for response-row warping at photon energy `e_p`.
///
/// With `has_escape_peaks = false`, returns `[0, backscatter, compton, e_p - 10, e_p + 10, max_value]`.
/// With `has_escape_peaks = true`, also inserts single-escape (`e_p - 511 keV`) and
/// double-escape (`e_p - 1022 keV`) boundaries and sorts all boundaries ascending.
pub fn calculate_regions(e_p: f64, max_value: f64, has_escape_peaks: bool) -> Vec<f64> {
    let backscatter = get_backscatter_e(e_p);
    let compton = e_p - backscatter;
    let below_peak = e_p - 10.0;
    let above_peak = e_p + 10.0;

    if !has_escape_peaks {
        vec![0.0, backscatter, compton, below_peak, above_peak, max_value]
    } else {
        let single_escape = e_p - 511.0;
        let double_escape = e_p - 1022.0;
        let mut r = vec![
            0.0,
            backscatter,
            compton,
            below_peak,
            above_peak,
            single_escape,
            double_escape,
            max_value,
        ];
        r.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        r
    }
}

/// Interpolate a single output row, returning its `(indices, values)`.
/// An empty result means the requested peak energy was outside the reference range.
fn compute_row(
    req_e: f64,
    resp: &Array2<f64>,
    ref_indices: &[f64],
    ref_e_axis: &[f64],
    req_e_axis: &[f64],
) -> (Vec<usize>, Vec<f64>) {
    // Bracket the requested peak energy in `ref_indices`. `i == 0` would make
    // `ref_indices[i-1]` underflow; `None` means `req_e` exceeds every
    // reference energy. Both are handled as "empty output" here.
    let high_row_i = match find_index_from_energy(req_e, ref_indices) {
        Some(i) if i > 0 && i < ref_indices.len() => i,
        _ => return (Vec::new(), Vec::new()),
    };
    let high_e = ref_indices[high_row_i];
    let low_e = ref_indices[high_row_i - 1];

    let high_row = normalize_row(resp.row(high_row_i));
    let low_row = normalize_row(resp.row(high_row_i - 1));

    let mut row_buffer = vec![0.0_f64; req_e_axis.len()];
    interpolate_response_row(
        req_e,
        req_e_axis,
        ref_e_axis,
        low_e,
        &low_row,
        high_e,
        &high_row,
        &mut row_buffer,
    );

    // NOTE: NaN entries from out-of-domain region warps are excluded from the
    // normalization sum and subsequently dropped by the `v > SPARSITY_THRESHOLD` filter.
    let nansum: f64 = row_buffer.iter().filter(|v| !v.is_nan()).sum();
    for v in row_buffer.iter_mut() {
        *v /= nansum;
    }

    let mut indices = Vec::new();
    let mut values = Vec::new();
    for (j, &v) in row_buffer.iter().enumerate() {
        if v > SPARSITY_THRESHOLD {
            indices.push(j);
            values.push(v);
        }
    }
    (indices, values)
}

/// Returns the index of the first element `>= e` in `array`, or `None` if all are `< e`.
#[inline]
pub fn find_index_from_energy(e: f64, array: &[f64]) -> Option<usize> {
    let mut i = 0;
    while i < array.len() && array[i] < e {
        i += 1;
    }
    if i == array.len() { None } else { Some(i) }
}

/// Computes the 180° Compton-backscatter photon energy (`keV`) for incident energy `e_p` (`keV`).
#[inline]
pub fn get_backscatter_e(e_p: f64) -> f64 {
    e_p / (1.0 + 2.0 * e_p / 511.0)
}

/// Interpolates the response value for a single `(peak_energy, column_energy)` pair.
#[allow(clippy::too_many_arguments)]
#[inline]
fn interpolate_point(
    j_k: f64,
    e_i: f64,
    e_1: f64,
    e_2: f64,
    e_1_regions: &[f64],
    e_2_regions: &[f64],
    e_i_regions: &[f64],
    ref_e_axis: &[f64],
    y_1: &[f64],
    y_2: &[f64],
) -> f64 {
    // INVARIANT: Return NaN when `j_k` falls outside the interior region brackets;
    // the sparsity filter in `compute_row` discards NaN entries.
    let k = match find_index_from_energy(j_k, e_i_regions) {
        Some(k) if k > 0 && k < e_i_regions.len() => k,
        _ => return f64::NAN,
    };

    let denom = e_i_regions[k] - e_i_regions[k - 1];
    let t = (j_k - e_i_regions[k - 1]) / denom;

    let e1_jk = t.mul_add(e_1_regions[k] - e_1_regions[k - 1], e_1_regions[k - 1]);
    let e2_jk = t.mul_add(e_2_regions[k] - e_2_regions[k - 1], e_2_regions[k - 1]);

    let y1_jk = interpolate_point_on_axis(e1_jk, ref_e_axis, y_1);
    let y2_jk = interpolate_point_on_axis(e2_jk, ref_e_axis, y_2);

    linear_interpolation(e_i, e_2, e_1, y2_jk, y1_jk)
}

/// Linearly interpolates `y_array` at coordinate `x` along ascending `x_array`.
///
/// Returns `f64::NAN` if `x` lies outside the interior `(x_array[0], x_array[last]]`.
#[inline]
pub fn interpolate_point_on_axis(x: f64, x_array: &[f64], y_array: &[f64]) -> f64 {
    match find_index_from_energy(x, x_array) {
        Some(i) if i > 0 && i < x_array.len() => {
            linear_interpolation(x, x_array[i - 1], x_array[i], y_array[i - 1], y_array[i])
        }
        _ => f64::NAN,
    }
}

/// Fills `row_buffer` with the interpolated response row at peak energy `e_p`.
#[allow(clippy::too_many_arguments)]
fn interpolate_response_row(
    e_p: f64,
    req_e_axis: &[f64],
    ref_e_axis: &[f64],
    low_e: f64,
    low_row: &[f64],
    high_e: f64,
    high_row: &[f64],
    row_buffer: &mut [f64],
) {
    debug_assert_eq!(row_buffer.len(), req_e_axis.len());

    // NOTE: Pair production (and single/double escape peaks) only occurs above 2 * m_e c^2 = 1022 keV.
    let has_escape_peaks = low_e > 1022.0;
    let max_req = req_e_axis.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    let low_regions = calculate_regions(low_e, max_req, has_escape_peaks);
    let high_regions = calculate_regions(high_e, max_req, has_escape_peaks);

    let n_regions = low_regions.len();
    let mut e_i_regions = Vec::with_capacity(n_regions);
    let t = (e_p - low_e) / (high_e - low_e);
    for k in 0..n_regions {
        e_i_regions.push(t.mul_add(high_regions[k] - low_regions[k], low_regions[k]));
    }

    for i in 0..req_e_axis.len() {
        row_buffer[i] = interpolate_point(
            req_e_axis[i],
            e_p,
            high_e,
            low_e,
            &high_regions,
            &low_regions,
            &e_i_regions,
            ref_e_axis,
            high_row,
            low_row,
        );
    }
}

/// Evaluates the two-point linear interpolant through `(x1, y1)` and `(x2, y2)` at `x`.
#[inline]
pub fn linear_interpolation(x: f64, x1: f64, x2: f64, y1: f64, y2: f64) -> f64 {
    y1 + (x - x1) * (y2 - y1) / (x2 - x1)
}

#[inline]
fn normalize_row(row: ndarray::ArrayView1<'_, f64>) -> Vec<f64> {
    let sum: f64 = row.iter().sum();
    row.iter().map(|&v| v / sum).collect()
}

/// Interpolates `response_matrix` to `requested_indices` on `requested_e_axis` as a normalized CSR matrix.
///
/// Rows of `response_matrix` correspond to incident photon energies `ref_indices` (`keV`)
/// and columns to deposited energies `ref_e_axis` (`keV`). Each in-range output row is
/// normalized to sum to `1.0`; out-of-range rows are empty.
///
/// # Panics
///
/// Panics if `response_matrix.nrows() != ref_indices.len()`,
/// `response_matrix.ncols() != ref_e_axis.len()`, or `requested_indices` is empty.
pub fn process_matrix(
    response_matrix: &Array2<f64>,
    ref_indices: &[f64],
    ref_e_axis: &[f64],
    requested_indices: &[f64],
    requested_e_axis: &[f64],
) -> CsrMatrix {
    assert_eq!(
        response_matrix.nrows(),
        ref_indices.len(),
        "response rows must match ref_indices"
    );
    assert_eq!(
        response_matrix.ncols(),
        ref_e_axis.len(),
        "response columns must match ref_E_axis"
    );

    let n_req = requested_indices.len();
    let n_col = requested_e_axis.len();

    let compute = |i: usize| -> (Vec<usize>, Vec<f64>) {
        compute_row(
            requested_indices[i],
            response_matrix,
            ref_indices,
            ref_e_axis,
            requested_e_axis,
        )
    };

    // Parallel per-row construction. Rows are fully independent; each writes
    // its own buffers, then the results are merged sequentially to build the
    // CSR offsets (order-preserving `collect`).
    let per_row: Vec<(Vec<usize>, Vec<f64>)> = if n_req >= PARALLEL_OUTER_THRESHOLD {
        (0..n_req).into_par_iter().map(compute).collect()
    } else {
        (0..n_req).map(compute).collect()
    };

    let nnz: usize = per_row.iter().map(|(idx, _)| idx.len()).sum();
    let mut offsets = Vec::with_capacity(n_req + 1);
    let mut indices = Vec::with_capacity(nnz);
    let mut values = Vec::with_capacity(nnz);
    offsets.push(0);
    for (idx_row, val_row) in per_row {
        indices.extend(idx_row);
        values.extend(val_row);
        offsets.push(indices.len());
    }

    CsrMatrix::from_parts(offsets, indices, values, n_col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_process_matrix_and_helpers() {
        assert_eq!(find_index_from_energy(5.0, &[1.0, 5.0, 10.0]), Some(1));
        assert_eq!(find_index_from_energy(20.0, &[1.0, 5.0, 10.0]), None);
        assert!((linear_interpolation(1.5, 1.0, 2.0, 10.0, 20.0) - 15.0).abs() < 1e-12);
        assert!(interpolate_point_on_axis(0.5, &[1.0, 2.0], &[10.0, 20.0]).is_nan());
        assert!((interpolate_point_on_axis(1.5, &[1.0, 2.0], &[10.0, 20.0]) - 15.0).abs() < 1e-12);

        let reg_no_esc = calculate_regions(662.0, 1500.0, false);
        assert_eq!(reg_no_esc.len(), 6);
        let reg_esc = calculate_regions(1460.0, 2000.0, true);
        assert_eq!(reg_esc.len(), 8);

        // Synthetic 3-row response matrix
        let ref_e: Vec<f64> = (0..20).map(|i| i as f64 * 100.0).collect();
        let ref_idx = vec![300.0, 700.0, 1400.0];
        let mut resp = Array2::<f64>::zeros((3, 20));
        resp[(0, 3)] = 1.0;
        resp[(1, 7)] = 1.0;
        resp[(2, 14)] = 1.0;

        let req_idx = vec![200.0, 500.0, 1000.0, 1600.0];
        let csr = process_matrix(&resp, &ref_idx, &ref_e, &req_idx, &ref_e);
        assert_eq!(csr.nrows(), 4);
        assert_eq!(csr.ncols(), 20);
        // Out-of-range rows (200.0 <= 300.0, 1600.0 > 1400.0) are empty
        assert_eq!(csr.offsets[1] - csr.offsets[0], 0);
        assert_eq!(csr.offsets[4] - csr.offsets[3], 0);
        // Interior rows (500.0, 1000.0) are non-empty
        assert!(csr.offsets[2] - csr.offsets[1] > 0);
        assert!(csr.offsets[3] - csr.offsets[2] > 0);

        // Exercise parallel outer threshold (>= 32 rows)
        let many_req: Vec<f64> = (0..36).map(|i| (i as f64).mul_add(25.0, 350.0)).collect();
        let csr_par = process_matrix(&resp, &ref_idx, &ref_e, &many_req, &ref_e);
        assert_eq!(csr_par.nrows(), 36);
    }
}
