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

/// Bundled context for warping a single response row between bracketing references.
struct RowInterpContext<'ctx> {
    e_p: f64,
    high_e: f64,
    high_row: &'ctx [f64],
    low_e: f64,
    low_row: &'ctx [f64],
    ref_e_axis: &'ctx [f64],
    req_e_axis: &'ctx [f64],
}

/// Bundled context for interpolating one `(peak_energy, column_energy)` entry.
struct WarpedPointContext<'ctx> {
    e_1: f64,
    e_1_regions: &'ctx [f64],
    e_2: f64,
    e_2_regions: &'ctx [f64],
    e_i: f64,
    e_i_regions: &'ctx [f64],
    ref_e_axis: &'ctx [f64],
    y_1: &'ctx [f64],
    y_2: &'ctx [f64],
}

/// Computes physical feature region boundaries (`keV`) for response-row warping at photon energy `e_p`.
///
/// With `has_escape_peaks = false`, returns `[0, backscatter, compton, e_p - 10, e_p + 10, max_value]`.
/// With `has_escape_peaks = true`, also inserts single-escape (`e_p - 511 keV`) and
/// double-escape (`e_p - 1022 keV`) boundaries and sorts all boundaries ascending.
#[must_use]
pub fn calculate_regions(e_p: f64, max_value: f64, has_escape_peaks: bool) -> Vec<f64> {
    let backscatter = get_backscatter_e(e_p);
    let compton = e_p - backscatter;
    let below_peak = e_p - 10.0_f64;
    let above_peak = e_p + 10.0_f64;

    if has_escape_peaks {
        let single_escape = e_p - 511.0;
        let double_escape = e_p - 1022.0;
        let mut regions = vec![
            0.0,
            backscatter,
            compton,
            below_peak,
            above_peak,
            single_escape,
            double_escape,
            max_value,
        ];
        regions.sort_by(|lhs, rhs| lhs.partial_cmp(rhs).unwrap_or(std::cmp::Ordering::Equal));
        regions
    } else {
        vec![0.0, backscatter, compton, below_peak, above_peak, max_value]
    }
}

/// Interpolates a single output row, returning its `(indices, values)`.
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
    let Some(high_row_i) = find_index_from_energy(req_e, ref_indices).filter(|&idx| idx > 0) else {
        return (Vec::new(), Vec::new());
    };
    let low_row_i = high_row_i.saturating_sub(1);
    let (Some(&high_e), Some(&low_e)) = (ref_indices.get(high_row_i), ref_indices.get(low_row_i))
    else {
        return (Vec::new(), Vec::new());
    };

    let high_row = normalize_row(&resp.row(high_row_i));
    let low_row = normalize_row(&resp.row(low_row_i));

    let mut row_buffer = vec![0.0_f64; req_e_axis.len()];
    let ctx = RowInterpContext {
        e_p: req_e,
        high_e,
        high_row: &high_row,
        low_e,
        low_row: &low_row,
        ref_e_axis,
        req_e_axis,
    };
    interpolate_response_row(&ctx, &mut row_buffer);

    // NOTE: NaN entries from out-of-domain region warps are excluded from the
    // normalization sum and subsequently dropped by the `val > SPARSITY_THRESHOLD` filter.
    let nansum: f64 = row_buffer.iter().filter(|val| !val.is_nan()).sum();
    for val in &mut row_buffer {
        *val /= nansum;
    }

    let mut indices = Vec::new();
    let mut values = Vec::new();
    for (col_idx, &val) in row_buffer.iter().enumerate() {
        if val > SPARSITY_THRESHOLD {
            indices.push(col_idx);
            values.push(val);
        }
    }
    (indices, values)
}

/// Returns the index of the first element `>= energy` in `array`, or `None` if all are `< energy`.
#[inline]
#[must_use]
pub fn find_index_from_energy(energy: f64, array: &[f64]) -> Option<usize> {
    array
        .iter()
        .enumerate()
        .find_map(|(idx, &val)| if val < energy { None } else { Some(idx) })
}

/// Computes the 180° Compton-backscatter photon energy (`keV`) for incident energy `e_p` (`keV`).
#[inline]
#[must_use]
pub fn get_backscatter_e(e_p: f64) -> f64 {
    e_p / (1.0 + 2.0 * e_p / 511.0)
}

/// Interpolates the response value for a single `(peak_energy, column_energy)` pair.
#[inline]
fn interpolate_point(ctx: &WarpedPointContext<'_>, col_energy: f64) -> f64 {
    // INVARIANT: Return NaN when `col_energy` falls outside the interior region brackets;
    // the sparsity filter in `compute_row` discards NaN entries.
    let Some(reg_idx) = find_index_from_energy(col_energy, ctx.e_i_regions).filter(|&idx| idx > 0)
    else {
        return f64::NAN;
    };
    let prev = reg_idx.saturating_sub(1);
    let (Some(&ei_lo), Some(&ei_hi), Some(&e1_lo), Some(&e1_hi), Some(&e2_lo), Some(&e2_hi)) = (
        ctx.e_i_regions.get(prev),
        ctx.e_i_regions.get(reg_idx),
        ctx.e_1_regions.get(prev),
        ctx.e_1_regions.get(reg_idx),
        ctx.e_2_regions.get(prev),
        ctx.e_2_regions.get(reg_idx),
    ) else {
        return f64::NAN;
    };

    let denom = ei_hi - ei_lo;
    let frac = (col_energy - ei_lo) / denom;

    let e1_jk = frac.mul_add(e1_hi - e1_lo, e1_lo);
    let e2_jk = frac.mul_add(e2_hi - e2_lo, e2_lo);

    let y1_jk = interpolate_point_on_axis(e1_jk, ctx.ref_e_axis, ctx.y_1);
    let y2_jk = interpolate_point_on_axis(e2_jk, ctx.ref_e_axis, ctx.y_2);

    linear_interpolation(ctx.e_i, ctx.e_2, ctx.e_1, y2_jk, y1_jk)
}

/// Linearly interpolates `y_array` at coordinate `x` along ascending `x_array`.
///
/// Returns `f64::NAN` if `x` lies outside the interior `(x_array[0], x_array[last]]`.
#[inline]
#[must_use]
pub fn interpolate_point_on_axis(x: f64, x_array: &[f64], y_array: &[f64]) -> f64 {
    let Some(idx) = find_index_from_energy(x, x_array).filter(|&idx| idx > 0) else {
        return f64::NAN;
    };
    let prev = idx.saturating_sub(1);
    let (Some(&x0), Some(&x1), Some(&y0), Some(&y1)) = (
        x_array.get(prev),
        x_array.get(idx),
        y_array.get(prev),
        y_array.get(idx),
    ) else {
        return f64::NAN;
    };
    linear_interpolation(x, x0, x1, y0, y1)
}

/// Fills `row_buffer` with the interpolated response row described by `ctx`.
fn interpolate_response_row(ctx: &RowInterpContext<'_>, row_buffer: &mut [f64]) {
    debug_assert_eq!(
        row_buffer.len(),
        ctx.req_e_axis.len(),
        "row_buffer must match req_e_axis length"
    );

    // NOTE: Pair production (and single/double escape peaks) only occurs above 2 * m_e c^2 = 1022 keV.
    let has_escape_peaks = ctx.low_e > 1_022.0_f64;
    let max_req = ctx
        .req_e_axis
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);

    let low_regions = calculate_regions(ctx.low_e, max_req, has_escape_peaks);
    let high_regions = calculate_regions(ctx.high_e, max_req, has_escape_peaks);

    let frac = (ctx.e_p - ctx.low_e) / (ctx.high_e - ctx.low_e);
    let e_i_regions: Vec<f64> = low_regions
        .iter()
        .zip(high_regions.iter())
        .map(|(&lo_reg, &hi_reg)| frac.mul_add(hi_reg - lo_reg, lo_reg))
        .collect();

    let point_ctx = WarpedPointContext {
        e_1: ctx.high_e,
        e_1_regions: &high_regions,
        e_2: ctx.low_e,
        e_2_regions: &low_regions,
        e_i: ctx.e_p,
        e_i_regions: &e_i_regions,
        ref_e_axis: ctx.ref_e_axis,
        y_1: ctx.high_row,
        y_2: ctx.low_row,
    };

    for (cell, &col_energy) in row_buffer.iter_mut().zip(ctx.req_e_axis.iter()) {
        *cell = interpolate_point(&point_ctx, col_energy);
    }
}

/// Evaluates the two-point linear interpolant through `(x1, y1)` and `(x2, y2)` at `x`.
#[inline]
#[must_use]
pub fn linear_interpolation(x: f64, x1: f64, x2: f64, y1: f64, y2: f64) -> f64 {
    y1 + (x - x1) * (y2 - y1) / (x2 - x1)
}

#[inline]
fn normalize_row(row: &ndarray::ArrayView1<'_, f64>) -> Vec<f64> {
    let sum: f64 = row.iter().sum();
    row.iter().map(|&val| val / sum).collect()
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
#[must_use]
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

    let compute = |&req_e: &f64| -> (Vec<usize>, Vec<f64>) {
        compute_row(
            req_e,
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
        requested_indices.par_iter().map(compute).collect()
    } else {
        requested_indices.iter().map(compute).collect()
    };

    let nnz: usize = per_row.iter().map(|(idx, _)| idx.len()).sum();
    let mut offsets = Vec::with_capacity(n_req.saturating_add(1));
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
    fn process_matrix_and_helpers() {
        assert_eq!(
            find_index_from_energy(5.0, &[1.0_f64, 5.0_f64, 10.0_f64]),
            Some(1)
        );
        assert_eq!(
            find_index_from_energy(20.0, &[1.0_f64, 5.0_f64, 10.0_f64]),
            None
        );
        assert!((linear_interpolation(1.5, 1.0, 2.0, 10.0, 20.0) - 15.0).abs() < 1e-12_f64);
        assert!(
            interpolate_point_on_axis(0.5, &[1.0_f64, 2.0_f64], &[10.0_f64, 20.0_f64]).is_nan()
        );
        assert!(
            (interpolate_point_on_axis(1.5, &[1.0_f64, 2.0_f64], &[10.0_f64, 20.0_f64]) - 15.0)
                .abs()
                < 1e-12_f64
        );

        let reg_no_esc = calculate_regions(662.0, 1500.0, false);
        assert_eq!(reg_no_esc.len(), 6);
        let reg_esc = calculate_regions(1460.0, 2000.0, true);
        assert_eq!(reg_esc.len(), 8);

        // Synthetic 3-row response matrix
        let ref_e: Vec<f64> = (0_i32..20_i32)
            .map(|idx| f64::from(idx) * 100.0_f64)
            .collect();
        let ref_idx = vec![300.0_f64, 700.0_f64, 1_400.0_f64];
        let mut resp = Array2::<f64>::zeros((3, 20));
        *resp.get_mut((0, 3)).unwrap() = 1.0_f64;
        *resp.get_mut((1, 7)).unwrap() = 1.0_f64;
        *resp.get_mut((2, 14)).unwrap() = 1.0_f64;

        let req_idx = vec![200.0_f64, 500.0_f64, 1_000.0_f64, 1_600.0_f64];
        let csr = process_matrix(&resp, &ref_idx, &ref_e, &req_idx, &ref_e);
        assert_eq!(csr.nrows(), 4);
        assert_eq!(csr.ncols(), 20);
        // Out-of-range rows (200.0 <= 300.0, 1600.0 > 1400.0) are empty
        assert_eq!(
            csr.offsets.get(1).copied().unwrap() - csr.offsets.first().copied().unwrap(),
            0
        );
        assert_eq!(
            csr.offsets.get(4).copied().unwrap() - csr.offsets.get(3).copied().unwrap(),
            0
        );
        // Interior rows (500.0, 1000.0) are non-empty
        assert!(csr.offsets.get(2).copied().unwrap() - csr.offsets.get(1).copied().unwrap() > 0);
        assert!(csr.offsets.get(3).copied().unwrap() - csr.offsets.get(2).copied().unwrap() > 0);

        // Exercise parallel outer threshold (>= 32 rows)
        let many_req: Vec<f64> = (0_i32..36_i32)
            .map(|idx| f64::from(idx).mul_add(25.0, 350.0))
            .collect();
        let csr_par = process_matrix(&resp, &ref_idx, &ref_e, &many_req, &ref_e);
        assert_eq!(csr_par.nrows(), 36);
    }
}
