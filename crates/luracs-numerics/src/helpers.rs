//! Shared numerical and array helper functions.

use ndarray::Array1;

/// Evaluates a polynomial at `x` using Horner's method.
///
/// Coefficients are ordered from highest degree to constant term:
/// `coeffs[0] * x^n + … + coeffs[n]` (matching `numpy.polyval`).
#[inline]
pub fn polyval(coeffs: &[f64], x: f64) -> f64 {
    coeffs.iter().fold(0.0, |acc, &c| f64::mul_add(acc, x, c))
}

/// Linearly interpolates `(xp, fp)` at query point `x`.
///
/// Clamps at the domain boundaries (`fp[0]` for `x <= xp[0]`, `fp[last]` for
/// `x >= xp[last]`) and returns `NaN` when `xp` is empty. Assumes `xp` is
/// sorted ascending and `xp.len() == fp.len()`.
pub fn interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    debug_assert_eq!(xp.len(), fp.len());
    if xp.is_empty() {
        return f64::NAN;
    }
    if x <= xp[0] {
        return fp[0];
    }
    if x >= xp[xp.len() - 1] {
        return fp[fp.len() - 1];
    }
    // INVARIANT: xp must be sorted ascending; boundary guards above ensure 0 < idx < xp.len().
    let idx = xp.partition_point(|&val| val < x);
    let x0 = xp[idx - 1];
    let x1 = xp[idx];
    let y0 = fp[idx - 1];
    let y1 = fp[idx];
    if (x1 - x0).abs() < 1e-12 {
        y0
    } else {
        y0 + (x - x0) * (y1 - y0) / (x1 - x0)
    }
}

/// Finds the leftmost insertion index in `arr` that maintains ascending order.
///
/// Equivalent to `numpy.searchsorted(arr, v, side='left')`.
#[inline]
pub fn searchsorted_left(arr: &[f64], v: f64) -> usize {
    arr.partition_point(|&x| x < v)
}

/// Finds the leftmost insertion index in `arr` that maintains ascending order.
///
/// Falls back to a linear scan when `arr` is non-contiguous in memory.
#[inline]
pub fn searchsorted_left_arr(arr: &Array1<f64>, v: f64) -> usize {
    arr.as_slice()
        .map(|s| s.partition_point(|&x| x < v))
        .unwrap_or_else(|| {
            let mut i = 0;
            while i < arr.len() && arr[i] < v {
                i += 1;
            }
            i
        })
}

/// Returns `true` if slice elements are monotonically non-decreasing.
#[inline]
pub fn is_monotonic_increasing(xp: &[f64]) -> bool {
    xp.windows(2).all(|w| w[0] <= w[1])
}

/// Computes the median of `x`, returning `NaN` when `x` is empty.
///
/// For even-length slices, returns the arithmetic mean of the two central values.
/// Orders `f64` elements via [`f64::total_cmp`].
pub fn median(x: &[f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    let mut sorted = x.to_vec();
    let n = sorted.len();
    let mid = n / 2;
    let (_, upper_mid, _) = sorted.select_nth_unstable_by(mid, f64::total_cmp);
    let upper_val = *upper_mid;
    if n % 2 == 1 {
        upper_val
    } else {
        // NOTE: After select_nth_unstable_by(mid), every element in sorted[..mid] is <= upper_val,
        // so its maximum is the exact lower middle element in O(n) without a full sort.
        let lower_val = sorted[..mid]
            .iter()
            .copied()
            .max_by(f64::total_cmp)
            .unwrap_or(upper_val);
        0.5 * (lower_val + upper_val)
    }
}

/// Computes the arithmetic mean of all finite elements in `v`.
///
/// Returns `None` if `v` is empty or contains no finite values.
pub fn nanmean(v: &[f64]) -> Option<f64> {
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for &x in v {
        if x.is_finite() {
            sum += x;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(sum / count as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_polyval_interp_searchsorted_monotonic_median_nanmean() {
        // polyval: 2x^2 + 3x + 1 at x = 2 => 8 + 6 + 1 = 15
        assert!((polyval(&[2.0, 3.0, 1.0], 2.0) - 15.0).abs() < 1e-12);

        // interp: empty, below, above, flat segment, linear interior
        assert!(interp(1.0, &[], &[]).is_nan());
        let xp = [0.0, 10.0, 10.0, 20.0];
        let fp = [1.0, 11.0, 11.0, 31.0];
        assert!((interp(-5.0, &xp, &fp) - 1.0).abs() < 1e-12);
        assert!((interp(25.0, &xp, &fp) - 31.0).abs() < 1e-12);
        assert!((interp(10.0, &xp, &fp) - 11.0).abs() < 1e-12);
        assert!((interp(15.0, &xp, &fp) - 21.0).abs() < 1e-12);
        let xp_dup = [0.0, 10.0, 10.0 + 1e-14, 20.0];
        let fp_dup = [1.0, 11.0, 20.0, 31.0];
        assert!((interp(10.0 + 5e-15, &xp_dup, &fp_dup) - 11.0).abs() < 1e-12);

        // searchsorted_left & searchsorted_left_arr (contiguous & non-contiguous)
        assert_eq!(searchsorted_left(&xp, 10.0), 1);
        let arr = Array1::from_vec(vec![1.0, 3.0, 5.0, 7.0]);
        assert_eq!(searchsorted_left_arr(&arr, 4.0), 2);
        let non_contig = arr.slice(ndarray::s![..;2]);
        assert_eq!(searchsorted_left_arr(&non_contig.to_owned(), 4.0), 1);
        let mut flipped = Array1::from_vec(vec![7.0, 5.0, 3.0, 1.0]);
        flipped.invert_axis(ndarray::Axis(0));
        assert!(flipped.as_slice().is_none());
        assert_eq!(searchsorted_left_arr(&flipped, 4.0), 2);

        // is_monotonic_increasing
        assert!(is_monotonic_increasing(&[1.0, 1.0, 2.0, 5.0]));
        assert!(!is_monotonic_increasing(&[1.0, 3.0, 2.0]));

        // median
        assert!(median(&[]).is_nan());
        assert!((median(&[5.0, 1.0, 3.0]) - 3.0).abs() < 1e-12);
        assert!((median(&[4.0, 1.0, 3.0, 2.0]) - 2.5).abs() < 1e-12);

        // nanmean
        assert_eq!(nanmean(&[f64::NAN, f64::INFINITY]), None);
        assert_eq!(nanmean(&[2.0, f64::NAN, 4.0]), Some(3.0));
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_median_and_nanmean_lie_within_min_max(
                vals in prop::collection::vec(-1e6_f64..1e6_f64, 1..128)
            ) {
                let min_v = vals.iter().copied().fold(f64::INFINITY, f64::min);
                let max_v = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let med = median(&vals);
                let mean = nanmean(&vals).unwrap();
                prop_assert!(med >= min_v - 1e-12 && med <= max_v + 1e-12);
                prop_assert!(mean >= min_v - 1e-12 && mean <= max_v + 1e-12);
            }

            #[test]
            fn prop_searchsorted_left_partitions_sorted_slice(
                mut xs in prop::collection::vec(-1e4_f64..1e4_f64, 0..64),
                q in -1e4_f64..1e4_f64,
            ) {
                xs.sort_by(f64::total_cmp);
                let idx = searchsorted_left(&xs, q);
                prop_assert!(idx <= xs.len());
                prop_assert!(xs[..idx].iter().all(|&v| v < q));
                prop_assert!(xs[idx..].iter().all(|&v| v >= q));
            }

            #[test]
            fn prop_interp_exact_at_knots_and_clamps_outside(
                steps in prop::collection::vec(0.1_f64..10.0_f64, 1..32),
                ys_raw in prop::collection::vec(-1e3_f64..1e3_f64, 33),
            ) {
                let mut xs = Vec::with_capacity(steps.len() + 1);
                let mut acc = 0.0;
                xs.push(acc);
                for s in steps {
                    acc += s;
                    xs.push(acc);
                }
                let ys = &ys_raw[..xs.len()];
                for (&x, &y) in xs.iter().zip(ys.iter()) {
                    prop_assert!((interp(x, &xs, ys) - y).abs() < 1e-9);
                }
                prop_assert!((interp(xs[0] - 10.0, &xs, ys) - ys[0]).abs() < 1e-12);
                prop_assert!((interp(*xs.last().unwrap() + 10.0, &xs, ys) - *ys.last().unwrap()).abs() < 1e-12);
            }
        }
    }
}
