//! Boundary-handling policies and zero-copy window iteration for 1-D filters.

/// Boundary-extension policy used when a filter window overhangs the ends of a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeMode {
    /// Reflects samples across the boundary without repeating the edge element (`d c b | a b c d | c b a`).
    Mirror,
    /// Wraps indices periodically modulo signal length.
    Wrap,
    /// Pads out-of-bounds positions with `0.0`.
    Zeros,
}

/// Builds `(left, right)` padded boundary buffers of length `3 * radius` for `signal`.
///
/// # Panics
///
/// Panics in debug builds if `signal.len() <= 2 * radius`, or in release builds if
/// `signal.len() < 2 * radius`.
#[must_use]
pub fn edge_buffers(signal: &[f64], radius: usize, edge_mode: EdgeMode) -> (Vec<f64>, Vec<f64>) {
    let len = signal.len();
    let two_radius = radius.saturating_mul(2);
    let three_radius = radius.saturating_mul(3);
    debug_assert!(len > two_radius, "signal length must exceed 2 * radius");

    let rad_i = radius.cast_signed();
    let two_rad_i = two_radius.cast_signed();
    let sample_at = |idx: isize| -> f64 {
        map_index(idx, len, edge_mode)
            .and_then(|pos| signal.get(pos).copied())
            .unwrap_or(0.0_f64)
    };

    let mut left = Vec::with_capacity(three_radius);
    for idx in rad_i.saturating_neg()..two_rad_i {
        left.push(sample_at(idx));
    }

    let right_start = len.saturating_sub(two_radius);
    let mut right = Vec::with_capacity(three_radius);
    for idx in right_start.cast_signed()..len.cast_signed().saturating_add(rad_i) {
        right.push(sample_at(idx));
    }

    (left, right)
}

/// Invokes `visitor` once for each sliding window of length `window_size` centered on `signal`.
///
/// Interior windows are yielded zero-copy directly from `signal`; only the boundary
/// overhang regions allocate temporary buffers.
#[inline]
pub fn for_each_window<F>(signal: &[f64], window_size: usize, edge_mode: EdgeMode, mut visitor: F)
where
    F: FnMut(&[f64]),
{
    let len = signal.len();
    let radius = window_size / 2;

    if len <= radius.saturating_mul(2) {
        let buf = full_padded_buffer(signal, radius, edge_mode);
        for w in buf.windows(window_size).take(len) {
            visitor(w);
        }
        return;
    }

    let (left, right) = edge_buffers(signal, radius, edge_mode);
    for w in left.windows(window_size).take(radius) {
        visitor(w);
    }
    for w in signal.windows(window_size) {
        visitor(w);
    }
    for w in right.windows(window_size).take(radius) {
        visitor(w);
    }
}

/// Returns a contiguous copy of `signal` padded by `radius` samples on both ends.
#[must_use]
pub fn full_padded_buffer(signal: &[f64], radius: usize, edge_mode: EdgeMode) -> Vec<f64> {
    let len = signal.len();
    let rad_i = radius.cast_signed();
    let mut buf = Vec::with_capacity(len.saturating_add(radius.saturating_mul(2)));
    for idx in rad_i.saturating_neg()..len.cast_signed().saturating_add(rad_i) {
        let val = map_index(idx, len, edge_mode)
            .and_then(|pos| signal.get(pos).copied())
            .unwrap_or(0.0_f64);
        buf.push(val);
    }
    buf
}

/// Maps a signed sample `index` into `0..len` according to `mode`, or `None` for zero-padded overhang.
#[inline]
#[must_use]
pub const fn map_index(index: isize, len: usize, mode: EdgeMode) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len_i = len.cast_signed();
    match mode {
        EdgeMode::Zeros => {
            if index < 0 || index >= len_i {
                None
            } else {
                Some(index.cast_unsigned())
            }
        }
        EdgeMode::Wrap => Some(index.rem_euclid(len_i).cast_unsigned()),
        EdgeMode::Mirror => {
            if len == 1 {
                return Some(0);
            }
            let period = len_i.saturating_sub(1).saturating_mul(2);
            let wrapped = index.rem_euclid(period);
            let mirrored = if wrapped < len_i {
                wrapped
            } else {
                period.saturating_sub(wrapped)
            };
            Some(mirrored.cast_unsigned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_modes_and_for_each_window() {
        assert_eq!(map_index(-1, 4, EdgeMode::Zeros), None);
        assert_eq!(map_index(4, 4, EdgeMode::Zeros), None);
        assert_eq!(map_index(2, 4, EdgeMode::Zeros), Some(2));
        assert_eq!(map_index(-1, 4, EdgeMode::Wrap), Some(3));
        assert_eq!(map_index(4, 4, EdgeMode::Wrap), Some(0));
        assert_eq!(map_index(-1, 4, EdgeMode::Mirror), Some(1));
        assert_eq!(map_index(4, 4, EdgeMode::Mirror), Some(2));
        assert_eq!(map_index(5, 1, EdgeMode::Mirror), Some(0));

        // Short signal path (n <= 2 * radius)
        let mut windows_short = Vec::new();
        for_each_window(&[10.0_f64, 20.0_f64], 3, EdgeMode::Zeros, |w| {
            windows_short.push(w.to_vec());
        });
        assert_eq!(
            windows_short,
            vec![
                vec![0.0_f64, 10.0_f64, 20.0_f64],
                vec![10.0_f64, 20.0_f64, 0.0_f64]
            ]
        );

        // Normal signal path (n > 2 * radius)
        let mut windows_long = Vec::new();
        for_each_window(
            &[1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64],
            3,
            EdgeMode::Mirror,
            |w| {
                windows_long.push(w.to_vec());
            },
        );
        assert_eq!(windows_long.len(), 4);
    }
}
