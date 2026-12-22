//! One-dimensional convolution, correlation, moving-average, and median filters.

use super::edge::{EdgeMode, edge_buffers, for_each_window, full_padded_buffer};

/// Re-anchor sliding sum periodically to eliminate floating-point drift and NaN/Inf lockup.
const DRIFT_RESET_INTERVAL: usize = 1024;

/// Convolves `signal` with an odd-length `kernel` using `edge_mode` boundary padding.
///
/// Returns an empty `Vec` if `signal` is empty or `kernel` is empty or even-length.
#[must_use]
pub fn convolve1d(signal: &[f64], kernel: &[f64], edge_mode: EdgeMode) -> Vec<f64> {
    if signal.is_empty() || kernel.is_empty() || kernel.len().is_multiple_of(2) {
        return Vec::new();
    }

    let rev_kernel: Vec<f64> = kernel.iter().rev().copied().collect();
    correlate1d(signal, &rev_kernel, edge_mode)
}

/// Cross-correlates `signal` with an odd-length `kernel` without reversing `kernel`.
///
/// Returns an empty `Vec` if `signal` is empty or `kernel` is empty or even-length.
#[must_use]
pub fn correlate1d(signal: &[f64], kernel: &[f64], edge_mode: EdgeMode) -> Vec<f64> {
    if signal.is_empty() || kernel.is_empty() || kernel.len().is_multiple_of(2) {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(signal.len());
    for_each_window(signal, kernel.len(), edge_mode, |window| {
        let acc = window
            .iter()
            .zip(kernel.iter())
            .map(|(&sample, &weight)| sample * weight)
            .sum();
        out.push(acc);
    });
    out
}

/// Computes a centered moving-average filter of odd width `window_size` over `signal`.
///
/// Periodically re-anchors the O(1) sliding sum every 1024 samples to prevent
/// floating-point drift. Returns an empty `Vec` if `signal` is empty or
/// `window_size` is zero or even.
#[must_use]
pub fn mean_filter(signal: &[f64], window_size: usize, edge_mode: EdgeMode) -> Vec<f64> {
    if signal.is_empty() || window_size == 0 || window_size.is_multiple_of(2) {
        return Vec::new();
    }

    let n = signal.len();
    let radius = window_size / 2;
    let inv_w = 1.0_f64 / f64::from(u32::try_from(window_size).unwrap_or(u32::MAX));
    let mut out = Vec::with_capacity(n);

    let mut push_sliding_means = |src: &[f64], count: usize| {
        if count == 0 {
            return;
        }
        let Some(first_win) = src.get(..window_size) else {
            return;
        };
        let mut sum: f64 = first_win.iter().sum();
        out.push(sum * inv_w);

        let mut win_iter = src.windows(window_size).skip(1);
        let mut outgoing_iter = src.iter();
        for idx in 1..count {
            let Some(cur_win) = win_iter.next() else {
                break;
            };
            let outgoing = outgoing_iter.next().copied().unwrap_or(0.0_f64);
            if idx % DRIFT_RESET_INTERVAL == 0 {
                sum = cur_win.iter().sum();
            } else {
                let incoming = cur_win.last().copied().unwrap_or(0.0_f64);
                sum += incoming - outgoing;
            }
            out.push(sum * inv_w);
        }
    };

    let two_radius = radius.saturating_mul(2);
    if n <= two_radius {
        let buf = full_padded_buffer(signal, radius, edge_mode);
        push_sliding_means(&buf, n);
        return out;
    }

    let (left, right) = edge_buffers(signal, radius, edge_mode);
    push_sliding_means(&left, radius);
    push_sliding_means(signal, n.saturating_sub(two_radius));
    push_sliding_means(&right, radius);

    out
}

/// Computes a centered sliding median filter of odd width `window_size` over `signal`.
///
/// Returns an empty `Vec` if `signal` is empty or `window_size` is zero or even.
#[must_use]
pub fn median_filter(signal: &[f64], window_size: usize, edge_mode: EdgeMode) -> Vec<f64> {
    if signal.is_empty() || window_size == 0 || window_size.is_multiple_of(2) {
        return Vec::new();
    }

    let radius = window_size / 2;
    let mut out = Vec::with_capacity(signal.len());
    let mut scratch = vec![0.0_f64; window_size];

    for_each_window(signal, window_size, edge_mode, |window| {
        scratch.copy_from_slice(window);
        let (_, median, _) = scratch.select_nth_unstable_by(radius, f64::total_cmp);
        out.push(*median);
    });

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_median_correlate_convolve() {
        // Empty/even invalid inputs
        assert_eq!(mean_filter(&[], 3, EdgeMode::Zeros), Vec::<f64>::new());
        assert_eq!(
            mean_filter(&[1.0_f64, 2.0_f64], 2, EdgeMode::Zeros),
            Vec::<f64>::new()
        );
        assert_eq!(median_filter(&[], 3, EdgeMode::Zeros), Vec::<f64>::new());
        assert_eq!(
            correlate1d(&[], &[1.0_f64], EdgeMode::Zeros),
            Vec::<f64>::new()
        );
        assert_eq!(
            convolve1d(&[1.0_f64], &[1.0_f64, 2.0_f64], EdgeMode::Zeros),
            Vec::<f64>::new()
        );

        // Short signal (n <= 2 * radius)
        let short_mean = mean_filter(&[3.0_f64, 6.0_f64], 3, EdgeMode::Zeros);
        assert_eq!(short_mean, vec![3.0_f64, 3.0_f64]);

        // Window size 1 (radius == 0 -> count == 0 in edge buffers)
        assert_eq!(
            mean_filter(&[1.0_f64, 2.0_f64, 3.0_f64], 1, EdgeMode::Mirror),
            vec![1.0_f64, 2.0_f64, 3.0_f64]
        );

        // Long signal (> 1024 to hit DRIFT_RESET_INTERVAL)
        let long_sig = vec![2.0_f64; 1100];
        let long_mean = mean_filter(&long_sig, 3, EdgeMode::Mirror);
        assert_eq!(long_mean.len(), 1100);
        assert!((long_mean.get(1050).copied().unwrap() - 2.0_f64).abs() < 1e-12_f64);

        // Median filter removes spike
        let med = median_filter(
            &[1.0_f64, 100.0_f64, 1.0_f64, 1.0_f64, 1.0_f64],
            3,
            EdgeMode::Zeros,
        );
        assert_eq!(med, vec![1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64]);

        // Asymmetric kernel distinguishes correlate1d vs convolve1d
        let sig = [0.0_f64, 0.0_f64, 10.0_f64, 0.0_f64, 0.0_f64];
        let kern = [1.0_f64, 2.0_f64, 3.0_f64];
        assert_eq!(
            correlate1d(&sig, &kern, EdgeMode::Zeros),
            vec![0.0_f64, 30.0_f64, 20.0_f64, 10.0_f64, 0.0_f64]
        );
        assert_eq!(
            convolve1d(&sig, &kern, EdgeMode::Zeros),
            vec![0.0_f64, 10.0_f64, 20.0_f64, 30.0_f64, 0.0_f64]
        );
    }
}
