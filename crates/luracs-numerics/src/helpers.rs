//! Shared numerical and array helper functions.

use ndarray::Array1;

/// Linearly interpolates `(xp, fp)` at query point `x`.
///
/// Clamps to `fp[0]` for `x <= xp[0]` and `fp[last]` for `x >= xp[last]`, and
/// returns `f64::NAN` if `xp` is empty. Assumes `xp` is sorted in non-decreasing
/// order and has the same length as `fp`.
///
/// # Panics
///
/// Panics in debug builds if `xp.len() != fp.len()`, or if `fp` is shorter than `xp`.
#[must_use]
pub fn interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    debug_assert_eq!(xp.len(), fp.len(), "xp and fp must have equal length");
    let (Some(&x_first), Some(&y_first)) = (xp.first(), fp.first()) else {
        return f64::NAN;
    };
    if x <= x_first {
        return y_first;
    }
    let (Some(&x_last), Some(&y_last)) = (xp.last(), fp.last()) else {
        return f64::NAN;
    };
    if x >= x_last {
        return y_last;
    }
    let idx = xp.partition_point(|&val| val < x);
    let prev = idx.saturating_sub(1);
    let (Some(&x0), Some(&x1), Some(&y0), Some(&y1)) =
        (xp.get(prev), xp.get(idx), fp.get(prev), fp.get(idx))
    else {
        return y_last;
    };
    // NOTE: Guard against duplicate/nearly coincident knots to avoid dividing by zero.
    if (x1 - x0).abs() < 1e-12_f64 {
        y0
    } else {
        y0 + (x - x0) * (y1 - y0) / (x1 - x0)
    }
}

/// Returns `true` if `xp` is monotonically non-decreasing.
#[inline]
#[must_use]
pub fn is_monotonic_increasing(xp: &[f64]) -> bool {
    xp.windows(2)
        .all(|win| matches!(win, [left, right] if left <= right))
}

/// Computes the median of `x`, returning `f64::NAN` for an empty slice.
///
/// For even-length slices, returns the arithmetic mean of the two central values.
#[must_use]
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
        let lower_val = sorted
            .get(..mid)
            .and_then(|half| half.iter().copied().max_by(f64::total_cmp))
            .unwrap_or(upper_val);
        f64::midpoint(lower_val, upper_val)
    }
}

/// Computes the arithmetic mean of all finite elements in `vals`.
///
/// Returns `None` if `vals` contains no finite values.
#[must_use]
pub fn nanmean(vals: &[f64]) -> Option<f64> {
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    let mut count_f = 0.0_f64;
    for &val in vals {
        if val.is_finite() {
            sum += val;
            count = count.saturating_add(1);
            count_f += 1.0_f64;
        }
    }
    if count == 0 {
        None
    } else {
        Some(sum / count_f)
    }
}

/// Evaluates a polynomial at `x` using Horner's method.
///
/// `coeffs` are ordered by descending degree: `coeffs[0] * x^n + … + coeffs[n]`.
#[inline]
#[must_use]
pub fn polyval(coeffs: &[f64], x: f64) -> f64 {
    coeffs
        .iter()
        .fold(0.0_f64, |acc, &coeff| f64::mul_add(acc, x, coeff))
}

/// Returns the lowest index at which `target` can be inserted into sorted `arr` while preserving order.
#[inline]
#[must_use]
pub fn searchsorted_left(arr: &[f64], target: f64) -> usize {
    arr.partition_point(|&val| val < target)
}

/// Returns the lowest index at which `target` can be inserted into sorted `arr` while preserving order.
#[inline]
#[must_use]
pub fn searchsorted_left_arr(arr: &Array1<f64>, target: f64) -> usize {
    arr.as_slice().map_or_else(
        || {
            let mut idx = 0_usize;
            while arr.get(idx).is_some_and(|&val| val < target) {
                idx = idx.saturating_add(1);
            }
            idx
        },
        |slice| slice.partition_point(|&val| val < target),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
                prop_assert!(med >= min_v - 1e-12_f64 && med <= max_v + 1e-12_f64);
                prop_assert!(mean >= min_v - 1e-12_f64 && mean <= max_v + 1e-12_f64);
            }

            #[test]
            fn prop_searchsorted_left_partitions_sorted_slice(
                mut xs in prop::collection::vec(-1e4_f64..1e4_f64, 0..64),
                query in -1e4_f64..1e4_f64,
            ) {
                xs.sort_by(f64::total_cmp);
                let idx = searchsorted_left(&xs, query);
                prop_assert!(idx <= xs.len());
                prop_assert!(xs.get(..idx).is_some_and(|slice| slice.iter().all(|&val| val < query)));
                prop_assert!(xs.get(idx..).is_some_and(|slice| slice.iter().all(|&val| val >= query)));
            }

            #[test]
            fn prop_interp_exact_at_knots_and_clamps_outside(
                steps in prop::collection::vec(0.1_f64..10.0_f64, 1..32),
                ys_raw in prop::collection::vec(-1e3_f64..1e3_f64, 33),
            ) {
                let mut xs = Vec::with_capacity(steps.len().saturating_add(1));
                let mut acc = 0.0_f64;
                xs.push(acc);
                for step in steps {
                    acc += step;
                    xs.push(acc);
                }
                let Some(ys) = ys_raw.get(..xs.len()) else {
                    return Err(TestCaseError::fail("ys_raw too short"));
                };
                for (&x_val, &y_val) in xs.iter().zip(ys.iter()) {
                    prop_assert!((interp(x_val, &xs, ys) - y_val).abs() < 1e-9_f64);
                }
                let x_first = xs.first().copied().unwrap();
                let y_first = ys.first().copied().unwrap();
                let x_last = xs.last().copied().unwrap();
                let y_last = ys.last().copied().unwrap();
                prop_assert!((interp(x_first - 10.0_f64, &xs, ys) - y_first).abs() < 1e-12_f64);
                prop_assert!((interp(x_last + 10.0_f64, &xs, ys) - y_last).abs() < 1e-12_f64);
            }
        }
    }

    #[test]
    fn polyval_and_interp_work() {
        // polyval: 2x^2 + 3x + 1 at x = 2 => 8 + 6 + 1 = 15
        assert!((polyval(&[2.0_f64, 3.0_f64, 1.0_f64], 2.0_f64) - 15.0_f64).abs() < 1e-12_f64);

        // interp: empty, below, above, flat segment, linear interior
        assert!(interp(1.0_f64, &[], &[]).is_nan());
        let xp = [0.0_f64, 10.0_f64, 10.0_f64, 20.0_f64];
        let fp = [1.0_f64, 11.0_f64, 11.0_f64, 31.0_f64];
        assert!((interp(-5.0_f64, &xp, &fp) - 1.0_f64).abs() < 1e-12_f64);
        assert!((interp(25.0_f64, &xp, &fp) - 31.0_f64).abs() < 1e-12_f64);
        assert!((interp(10.0_f64, &xp, &fp) - 11.0_f64).abs() < 1e-12_f64);
        assert!((interp(15.0_f64, &xp, &fp) - 21.0_f64).abs() < 1e-12_f64);
        let xp_dup = [0.0_f64, 10.0_f64, 10.0_f64 + 1e-14_f64, 20.0_f64];
        let fp_dup = [1.0_f64, 11.0_f64, 20.0_f64, 31.0_f64];
        assert!((interp(10.0_f64 + 5e-15_f64, &xp_dup, &fp_dup) - 11.0_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn searchsorted_handles_contiguous_and_flipped() {
        let xp = [0.0_f64, 10.0_f64, 10.0_f64, 20.0_f64];
        assert_eq!(searchsorted_left(&xp, 10.0_f64), 1);
        let arr = Array1::from_vec(vec![1.0_f64, 3.0_f64, 5.0_f64, 7.0_f64]);
        assert_eq!(searchsorted_left_arr(&arr, 4.0_f64), 2);
        let non_contig = arr.slice(ndarray::s![..;2]);
        assert_eq!(searchsorted_left_arr(&non_contig.to_owned(), 4.0_f64), 1);
        let mut flipped = Array1::from_vec(vec![7.0_f64, 5.0_f64, 3.0_f64, 1.0_f64]);
        flipped.invert_axis(ndarray::Axis(0));
        assert!(flipped.as_slice().is_none());
        assert_eq!(searchsorted_left_arr(&flipped, 4.0_f64), 2);
    }

    #[test]
    fn monotonic_median_and_nanmean_work() {
        assert!(is_monotonic_increasing(&[
            1.0_f64, 1.0_f64, 2.0_f64, 5.0_f64
        ]));
        assert!(!is_monotonic_increasing(&[1.0_f64, 3.0_f64, 2.0_f64]));

        assert!(median(&[]).is_nan());
        assert!((median(&[5.0_f64, 1.0_f64, 3.0_f64]) - 3.0_f64).abs() < 1e-12_f64);
        assert!((median(&[4.0_f64, 1.0_f64, 3.0_f64, 2.0_f64]) - 2.5_f64).abs() < 1e-12_f64);

        assert_eq!(nanmean(&[f64::NAN, f64::INFINITY]), None);
        assert_eq!(nanmean(&[2.0_f64, f64::NAN, 4.0_f64]), Some(3.0_f64));
    }
}
