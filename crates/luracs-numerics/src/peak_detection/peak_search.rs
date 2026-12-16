//! Top-level peak-detection entry points, configuration, and legacy
//! Anscombe-stabilized Savitzky-Golay derivative utilities.
//!
//! Default pipeline ([`find_peaks_with_config`] with `manual_window_length: None`):
//! 1. Input validation (`spectrum_x`/`spectrum_y` length, finiteness, monotonicity).
//! 2. Two-pass multi-scale Mexican-hat search with blind resolution self-calibration
//!    and adaptive LLS-SNIP continuum estimation (`multiscale`).
//! 3. Statistical validation, look-elsewhere gating, doublet rescue, and ROI
//!    refinement (`discriminator`).
//!
//! Legacy manual-window pipeline ([`find_peaks`]):
//! 1. Anscombe variance stabilization `2 * sqrt(max(y, 0) + 3/8)`.
//! 2. Cubic Savitzky-Golay 1st/2nd derivatives with MAD thresholding and NMS.
//! 3. Validation & ROI refinement via `discriminator`.

use crate::filters::savgol::{SavgolError, median, savgol_filter};

use super::discriminator::discriminate_candidates;
use super::multiscale::{CandidateRegion, run_multiscale_search};
use super::resolution::SelfCalibratedResolution;
use super::signal_utils::validate_spectrum_inputs;

/// Errors returned by peak-detection entry points.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PeakFinderError {
    /// Savitzky–Golay or rolling-window parameter error.
    #[error(transparent)]
    Savgol(#[from] SavgolError),
    /// `spectrum_y` and `spectrum_x` have different lengths.
    #[error("spectrum_y length ({y_len}) does not match spectrum_x length ({x_len})")]
    LengthMismatch {
        /// Length of `spectrum_y`.
        y_len: usize,
        /// Length of `spectrum_x`.
        x_len: usize,
    },
    /// `config.variance` length does not match `spectrum_y`.
    #[error("variance length ({variance_len}) does not match spectrum length ({spectrum_len})")]
    VarianceLengthMismatch {
        /// Length of the provided variance slice.
        variance_len: usize,
        /// Length of `spectrum_y`.
        spectrum_len: usize,
    },
    /// An input slice contains `NaN` or infinite values.
    #[error("{field} contains non-finite (NaN or infinite) values")]
    NonFiniteInput {
        /// Name of the offending input slice (`"spectrum_y"`, `"spectrum_x"`, or `"variance"`).
        field: &'static str,
    },
    /// `config.variance` contains negative values.
    #[error("variance contains negative values")]
    NegativeVariance,
    /// `spectrum_x` is not strictly increasing.
    #[error("spectrum_x must be strictly increasing")]
    NonMonotonicX,
}

/// Convenience result alias for [`PeakFinderError`].
pub type PeakResult<T> = std::result::Result<T, PeakFinderError>;

/// Validated peak region-of-interest indices `(left_edge_point, centre, right_edge_point)`.
pub type PeakRoi = (usize, usize, usize);

/// Polynomial degree used for Savitzky-Golay 1st and 2nd derivative filters.
const SAVGOL_POLYORDER: usize = 3;
/// Anscombe transform constant (`3/8`) for stabilizing Poisson variance.
const ANSCOMBE_OFFSET: f64 = 0.375;
/// Consistency factor converting MAD to a Gaussian standard deviation (`Φ⁻¹(3/4)`).
const MAD_NORMAL_SCALE: f64 = 0.6745;
/// MAD multiplier for 1st-derivative flank extrema.
const D1_SIGMA_THRESHOLD: f64 = 1.0;
/// MAD multiplier for 2nd-derivative peak-centre minima.
const D2_SIGMA_THRESHOLD: f64 = 2.0;
/// Minimum channel separation between candidate centres before fitting.
const MIN_PEAK_SEPARATION: usize = 2;

/// Applies the Anscombe variance-stabilizing transform to Poisson counting spectra.
///
/// Evaluates `z_i = 2 * sqrt(max(y_i, 0) + 3/8)`, transforming Poisson noise
/// (whose variance scales with `y_i`) into approximately uniform unit-variance
/// Gaussian noise across all energies.
#[must_use]
pub fn anscombe_transform(y: &[f64]) -> Vec<f64> {
    y.iter()
        .map(|&v| 2.0 * (v.max(0.0) + ANSCOMBE_OFFSET).sqrt())
        .collect()
}

/// Computes a robust MAD-based noise threshold `sigma * median(|x - med|) / 0.6745`.
#[must_use]
pub fn mad_threshold(x: &[f64], sigma: f64) -> f64 {
    let med = median(x);
    let abs_dev: Vec<f64> = x.iter().map(|v| (v - med).abs()).collect();
    let mad = median(&abs_dev);
    sigma * (mad / MAD_NORMAL_SCALE)
}

/// Computes a rolling MAD-based noise threshold with one value per sample.
///
/// # Errors
///
/// Returns [`PeakFinderError::Savgol`] with [`SavgolError::EvenWindow`] if
/// `window_length` is even.
pub fn local_mad_threshold(x: &[f64], window_length: usize, sigma: f64) -> PeakResult<Vec<f64>> {
    if window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length).into());
    }
    let radius = window_length / 2;
    let n = x.len();
    let mut threshold = vec![0.0; n];
    for (i, threshold_i) in threshold.iter_mut().enumerate() {
        let low = i.saturating_sub(radius);
        let high = (i + radius + 1).min(n);
        *threshold_i = mad_threshold(&x[low..high], sigma);
    }
    Ok(threshold)
}

/// Applies a sliding-window median filter with an odd `window_length`.
///
/// # Errors
///
/// Returns [`PeakFinderError::Savgol`] with [`SavgolError::EvenWindow`] if
/// `window_length` is even.
pub fn median_filter(x: &[f64], window_length: usize) -> PeakResult<Vec<f64>> {
    if window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length).into());
    }
    let radius = window_length / 2;
    let n = x.len();
    let mut out = vec![0.0; n];
    for (i, out_i) in out.iter_mut().enumerate() {
        let low = i.saturating_sub(radius);
        let high = (i + radius + 1).min(n);
        *out_i = median(&x[low..high]);
    }
    Ok(out)
}

/// Finds strict local minima in `x`, optionally keeping only dips where `-x[i] > threshold`.
#[must_use]
pub fn local_minima(x: &[f64], threshold: Option<f64>) -> Vec<usize> {
    let mut out = Vec::new();
    for i in 1..x.len().saturating_sub(1) {
        if x[i] < x[i - 1] && x[i] < x[i + 1] {
            if let Some(t) = threshold
                && !(-x[i])
                    .partial_cmp(&t)
                    .is_some_and(std::cmp::Ordering::is_gt)
            {
                continue;
            }
            out.push(i);
        }
    }
    out
}

/// Finds strict local maxima in `x`, optionally keeping only peaks where `x[i] > threshold`.
#[must_use]
pub fn local_maxima(x: &[f64], threshold: Option<f64>) -> Vec<usize> {
    let mut out = Vec::new();
    for i in 1..x.len().saturating_sub(1) {
        if x[i] > x[i - 1] && x[i] > x[i + 1] {
            if let Some(t) = threshold
                && !x[i].partial_cmp(&t).is_some_and(std::cmp::Ordering::is_gt)
            {
                continue;
            }
            out.push(i);
        }
    }
    out
}

/// Filters sorted `peaks` to keep only indices separated by more than `min_sep` channels.
#[must_use]
pub fn enforce_min_separation(peaks: &[usize], min_sep: usize) -> Vec<usize> {
    let mut filtered: Vec<usize> = Vec::new();
    for &p in peaks {
        match filtered.last() {
            None => filtered.push(p),
            Some(&last) if p.saturating_sub(last) > min_sep => filtered.push(p),
            _ => {}
        }
    }
    filtered
}

/// Performs strongest-first non-maximum suppression on 2nd-derivative minima `d2`.
///
/// Candidates with more negative `d2[p]` (stronger peak curvature) take priority
/// over weaker neighbors within `min_sep` channels. Returns kept indices sorted
/// in ascending channel order.
#[must_use]
pub fn enforce_min_separation_by_strength(
    peaks: &[usize],
    d2: &[f64],
    min_sep: usize,
) -> Vec<usize> {
    let mut order: Vec<usize> = peaks.to_vec();
    order.sort_by(|&a, &b| {
        let va = d2.get(a).copied().unwrap_or(0.0);
        let vb = d2.get(b).copied().unwrap_or(0.0);
        va.total_cmp(&vb)
    });

    let mut kept: Vec<usize> = Vec::new();
    for p in order {
        if kept.iter().all(|&k| p.abs_diff(k) > min_sep) {
            kept.push(p);
        }
    }
    kept.sort_unstable();
    kept
}

/// Pairs each candidate peak with its nearest left/right flank edges and expands by one span per side.
///
/// Expanding by one span ensures the discriminator sees sufficient continuum
/// flanking each candidate. Returns `(left_edge_point, centre, right_edge_point)`.
#[must_use]
pub fn post_process_peaks(
    peaks_idx: &[usize],
    left_edges_idx: &[usize],
    right_edges_idx: &[usize],
    array_length: usize,
) -> Vec<(usize, usize, usize)> {
    let mut regions = Vec::new();
    for &p in peaks_idx {
        let left = left_edges_idx.iter().filter(|&&v| v < p).max().copied();
        let right = right_edges_idx.iter().filter(|&&v| v > p).min().copied();

        let (Some(left), Some(right)) = (left, right) else {
            continue;
        };

        let span = right.saturating_sub(left);
        let left_edge_point = left.saturating_sub(span);
        let right_edge_point = (right + span).min(array_length.saturating_sub(1));

        regions.push((left_edge_point, p, right_edge_point));
    }
    regions
}

/// Configuration for [`find_peaks_with_config`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakFinderConfig<'a> {
    /// Detection significance threshold in sigma units (default `4.0`).
    pub sensitivity_sigma: f64,
    /// Optional manual Savitzky–Golay channel window override (`None` = automatic multi-scale).
    pub manual_window_length: Option<usize>,
    /// Optional per-channel count variance `Var(y_i)` (e.g. from live-time-scaled background subtraction).
    pub variance: Option<&'a [f64]>,
    /// Whether to attempt width-constrained 2-Gaussian splitting on broadened sub-Sparrow blends.
    pub split_blends: bool,
}

impl Default for PeakFinderConfig<'_> {
    fn default() -> Self {
        Self {
            sensitivity_sigma: 4.0,
            manual_window_length: None,
            variance: None,
            split_blends: true,
        }
    }
}

/// Diagnostic channel-aligned traces produced alongside peak detection.
#[derive(Debug, Clone, PartialEq)]
pub enum PeakSearchDiagnostics {
    /// Automatic multi-scale search traces: adaptive LLS-SNIP `continuum` and `-max_scale_snr`.
    Multiscale {
        /// Estimated smooth continuum baseline per channel.
        continuum: Vec<f64>,
        /// Negated maximum-over-scale matched-filter SNR per channel (peaks appear as minima).
        neg_snr: Vec<f64>,
    },
    /// Manual Savitzky–Golay derivative traces: 1st (`d1`) and 2nd (`d2`) derivatives.
    ManualSavgol {
        /// Smoothed 1st derivative of the variance-stabilized spectrum.
        d1: Vec<f64>,
        /// Smoothed 2nd derivative of the variance-stabilized spectrum.
        d2: Vec<f64>,
    },
}

impl PeakSearchDiagnostics {
    /// Returns `true` when produced by the automatic multi-scale pipeline.
    #[must_use]
    pub const fn is_multiscale(&self) -> bool {
        matches!(self, Self::Multiscale { .. })
    }

    /// Borrows the `(primary, secondary)` diagnostic traces regardless of mode.
    #[must_use]
    pub fn traces(&self) -> (&[f64], &[f64]) {
        match self {
            Self::Multiscale { continuum, neg_snr } => (continuum, neg_snr),
            Self::ManualSavgol { d1, d2 } => (d1, d2),
        }
    }

    /// Consumes `self` and returns the `(primary, secondary)` diagnostic trace vectors.
    #[must_use]
    pub fn into_traces(self) -> (Vec<f64>, Vec<f64>) {
        match self {
            Self::Multiscale { continuum, neg_snr } => (continuum, neg_snr),
            Self::ManualSavgol { d1, d2 } => (d1, d2),
        }
    }
}

/// Output of a peak-detection run, including accepted ROIs and diagnostic traces.
#[derive(Debug, Clone, PartialEq)]
pub struct PeakFinderResult {
    /// Accepted peaks as `(left_edge_point, centre, right_edge_point)`.
    pub peaks: Vec<PeakRoi>,
    /// Mode-specific diagnostic traces (multi-scale continuum/SNR or Savitzky–Golay derivatives).
    pub diagnostics: PeakSearchDiagnostics,
    /// Human-readable summary of the discriminator step.
    pub log_info: String,
    /// Self-calibrated detector resolution model inferred during discrimination.
    pub resolution: Option<SelfCalibratedResolution>,
}

/// Detects and validates gamma-ray peaks using [`PeakFinderConfig`].
///
/// # Errors
///
/// Returns [`PeakFinderError`] if:
/// - `spectrum_y` and `spectrum_x` differ in length ([`PeakFinderError::LengthMismatch`]),
/// - `config.variance` length differs from `spectrum_y` ([`PeakFinderError::VarianceLengthMismatch`]),
/// - any input contains `NaN` or infinity ([`PeakFinderError::NonFiniteInput`]),
/// - `config.variance` contains negative values ([`PeakFinderError::NegativeVariance`]),
/// - `spectrum_x` is not strictly increasing ([`PeakFinderError::NonMonotonicX`]), or
/// - `config.manual_window_length` fails Savitzky–Golay validation ([`PeakFinderError::Savgol`]).
///
/// # Examples
///
/// ```
/// use luracs_numerics::peak_detection::{PeakFinderConfig, find_peaks_with_config};
///
/// let x: Vec<f64> = (0..128).map(|i| i as f64 * 2.0).collect();
/// let y: Vec<f64> = (0..128)
///     .map(|i| {
///         let d = i as f64 - 64.0;
///         50.0 + 600.0 * (-0.5 * (d / 3.0).powi(2)).exp()
///     })
///     .collect();
///
/// let result = find_peaks_with_config(&y, &x, &PeakFinderConfig::default())?;
/// assert_eq!(result.peaks.len(), 1);
/// assert!((result.peaks[0].1 as isize - 64).abs() <= 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn find_peaks_with_config(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    config: &PeakFinderConfig<'_>,
) -> PeakResult<PeakFinderResult> {
    validate_spectrum_inputs(spectrum_y, spectrum_x, config.variance)?;

    if let Some(window_length) = config.manual_window_length {
        return find_peaks_manual(spectrum_y, spectrum_x, window_length, config);
    }

    let (candidates, continuum, neg_snr) = run_multiscale_search(spectrum_y, spectrum_x, config);
    let (mut accepted, log_info, resolution) =
        discriminate_candidates(spectrum_y, spectrum_x, &candidates, config);
    accepted.sort_by_key(|&(_, c, _)| c);

    tracing::debug!(
        candidates = candidates.len(),
        accepted = accepted.len(),
        sensitivity_sigma = config.sensitivity_sigma,
        "Multi-scale peak detection completed"
    );

    Ok(PeakFinderResult {
        peaks: accepted,
        diagnostics: PeakSearchDiagnostics::Multiscale { continuum, neg_snr },
        log_info,
        resolution,
    })
}

/// Detects and validates gamma-ray peaks in `(spectrum_x, spectrum_y)` using a manual Savitzky–Golay window.
///
/// `window_length` must be an odd integer `>= 5`.
///
/// # Errors
///
/// Returns [`PeakFinderError`] under the same conditions as [`find_peaks_with_config`],
/// including [`PeakFinderError::Savgol`] if `window_length` is invalid for the signal length.
pub fn find_peaks(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    window_length: usize,
) -> PeakResult<PeakFinderResult> {
    let cfg = PeakFinderConfig {
        manual_window_length: Some(window_length),
        ..PeakFinderConfig::default()
    };
    find_peaks_with_config(spectrum_y, spectrum_x, &cfg)
}

fn find_peaks_manual(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    window_length: usize,
    config: &PeakFinderConfig<'_>,
) -> PeakResult<PeakFinderResult> {
    if window_length == 0 || window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length).into());
    }

    // 1. Variance-stabilize counts across energy decades.
    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&v| v < 0.0);
    let stabilized: Vec<f64> = match config.variance {
        Some(v) if v.len() == spectrum_y.len() => spectrum_y
            .iter()
            .zip(v.iter())
            .map(|(&yi, &vi)| yi / vi.max(1.0).sqrt())
            .collect(),
        _ if is_net_or_var => spectrum_y.to_vec(),
        _ => anscombe_transform(spectrum_y),
    };

    // 2. Smooth 1st and 2nd derivatives via cubic Savitzky-Golay filter.
    let (d1, _) = savgol_filter(&stabilized, window_length, SAVGOL_POLYORDER, 1)?;
    let (d2, _) = savgol_filter(&stabilized, window_length, SAVGOL_POLYORDER, 2)?;

    // 3. Threshold extrema and suppress weak neighbouring candidates.
    let d2_sigma = if config.sensitivity_sigma.is_finite() {
        (0.5 * config.sensitivity_sigma).max(1.5)
    } else {
        D2_SIGMA_THRESHOLD
    };
    let threshold_d1 = mad_threshold(&d1, D1_SIGMA_THRESHOLD);
    let threshold_d2 = mad_threshold(&d2, d2_sigma);

    let raw_peaks = local_minima(&d2, Some(threshold_d2));
    let left_edges = local_maxima(&d1, Some(threshold_d1));
    let right_edges = local_minima(&d1, Some(threshold_d1));

    let peaks = enforce_min_separation_by_strength(&raw_peaks, &d2, MIN_PEAK_SEPARATION);
    let raw_candidates = post_process_peaks(&peaks, &left_edges, &right_edges, spectrum_y.len());
    let candidates: Vec<CandidateRegion> = raw_candidates
        .into_iter()
        .map(|(left, centre, right)| CandidateRegion {
            left,
            centre,
            right,
            sigma_est: None,
            sigma_pred: None,
        })
        .collect();

    // 4. Fit, validate, deduplicate, and refine ROI bounds.
    let (mut accepted, log_info, resolution) =
        discriminate_candidates(spectrum_y, spectrum_x, &candidates, config);
    accepted.sort_by_key(|&(_, c, _)| c);

    tracing::debug!(
        candidates = candidates.len(),
        accepted = accepted.len(),
        window_length,
        "Manual-window peak detection completed"
    );

    Ok(PeakFinderResult {
        peaks: accepted,
        diagnostics: PeakSearchDiagnostics::ManualSavgol { d1, d2 },
        log_info,
        resolution,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_local_mad_median_filter_and_find_peaks_branches() {
        assert!(matches!(
            local_mad_threshold(&[1.0, 2.0, 3.0], 2, 1.0),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(2)))
        ));
        let mad = local_mad_threshold(&[1.0, 2.0, 1.0, 10.0, 1.0, 2.0, 1.0], 3, 2.0).unwrap();
        assert_eq!(mad.len(), 7);

        assert!(matches!(
            median_filter(&[1.0, 2.0, 3.0], 4),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(4)))
        ));
        let med = median_filter(&[1.0, 100.0, 1.0, 1.0, 1.0], 3).unwrap();
        assert_eq!(&med[1..], &[1.0, 1.0, 1.0, 1.0]);

        // Even window error on find_peaks
        let x: Vec<f64> = (0..120).map(|i| i as f64).collect();
        assert!(matches!(
            find_peaks(&x, &x, 4),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(4)))
        ));

        // Spectrum with narrow + broad + noisy features to exercise rejection paths
        let mut y = vec![10.0; 120];
        for (i, yi) in y.iter_mut().enumerate() {
            let d1 = i as f64 - 40.0;
            let d2 = i as f64 - 80.0;
            *yi = 500.0f64.mul_add((-0.5 * d1 * d1 / 4.0).exp(), *yi);
            *yi = 300.0f64.mul_add((-0.5 * d2 * d2 / 6.0).exp(), *yi);
        }
        // Inject a 1-bin spike to trigger sanity/fit rejection
        y[15] = 200.0;
        let res = find_peaks(&y, &x, 5).unwrap();
        assert!(!res.peaks.is_empty());
        assert!(res.log_info.contains("Peak Candidates:"));

        // Direct edge-case checks for local_maxima, enforce_min_separation, post_process_peaks
        assert!(local_maxima(&[0.0, 5.0, 0.0], Some(10.0)).is_empty());
        assert_eq!(enforce_min_separation(&[10, 12, 20], 5), vec![10, 20]);
        let post = post_process_peaks(&[5, 50], &[10, 45], &[48, 55], 60);
        assert_eq!(post, vec![(35, 50, 59)]);

        // Narrow/flat/close peaks to exercise sanity, fit-failure, bad-fit, and duplicate rejections
        let mut x2: Vec<f64> = (0..120).map(|i| i as f64).collect();
        let mut y2 = vec![10.0; 120];
        for (i, yi) in y2.iter_mut().enumerate() {
            let d1 = i as f64 - 50.0;
            let d2 = i as f64 - 53.0;
            *yi = 400.0f64.mul_add((-0.5 * d1 * d1 / 2.0).exp(), *yi);
            *yi = 350.0f64.mul_add((-0.5 * d2 * d2 / 2.0).exp(), *yi);
        }
        drop(find_peaks(&y2, &x2, 5).unwrap());

        // Force broad peak > 20% width
        x2.iter_mut().for_each(|v| *v += 30.0);
        let broad: Vec<f64> = (0..120)
            .map(|i| {
                let d = i as f64 - 60.0;
                500.0f64.mul_add((-0.5 * d * d / (25.0 * 25.0)).exp(), 10.0)
            })
            .collect();
        drop(find_peaks(&broad, &x2, 5).unwrap());
    }

    #[test]
    fn find_peaks_detects_weak_high_energy_peak_on_noisy_compton_continuum() {
        let n = 512usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * 5.0).collect();
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_unit_normal = || -> f64 {
            let mut sum = 0.0;
            for _ in 0..6 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let u = ((seed >> 33) as f64) / ((1u64 << 31) as f64);
                sum += u;
            }
            (sum - 3.0) * std::f64::consts::SQRT_2
        };

        let y: Vec<f64> = x
            .iter()
            .map(|&e| {
                let continuum = 8_000.0f64.mul_add((-e / 250.0).exp(), 200.0);
                let p1 = 2_000.0 * (-0.5 * ((e - 661.7) / 15.0).powi(2)).exp();
                let p2 = 120.0 * (-0.5 * ((e - 1460.8) / 20.0).powi(2)).exp();
                let mean = continuum + p1 + p2;
                f64::mul_add(next_unit_normal(), mean.sqrt(), mean).max(0.0)
            })
            .collect();

        let res = find_peaks(&y, &x, 7).unwrap();
        let centres_kev: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x[c]).collect();

        let has_662 = centres_kev.iter().any(|&e| (e - 661.7).abs() < 15.0);
        let has_1461 = centres_kev.iter().any(|&e| (e - 1460.8).abs() < 20.0);
        assert!(
            has_662,
            "expected to detect 661.7 keV peak on noisy continuum, got centres: {centres_kev:?}"
        );
        assert!(
            has_1461,
            "expected to detect weak 1460.8 keV peak on noisy continuum, got centres: {centres_kev:?}"
        );

        for &(l, c, r) in &res.peaks {
            assert!(l < c && c < r, "invalid ROI ordering: ({l}, {c}, {r})");
            let width_kev = x[r] - x[l];
            assert!(
                width_kev > 20.0 && width_kev < 250.0,
                "unexpected ROI width {width_kev} keV for peak at {} keV",
                x[c]
            );
        }
    }

    #[test]
    fn find_peaks_keeps_stronger_peak_over_nearby_weak_bump() {
        let n = 200usize;
        let x: Vec<f64> = (0..n).map(|i| (i as f64).mul_add(2.0, 50.0)).collect();
        let mut y = vec![200.0; n];
        for (i, yi) in y.iter_mut().enumerate() {
            let d = i as f64 - 100.0;
            *yi = 400.0f64.mul_add((-0.5 * d * d / (3.0 * 3.0)).exp(), *yi);
        }
        y[97] += 120.0;

        let res = find_peaks(&y, &x, 5).unwrap();
        assert!(
            res.peaks.iter().any(|&(_, c, _)| c.abs_diff(100) <= 1),
            "expected strong peak near ch 100 to win over weak ch 97 bump, got: {:?}",
            res.peaks
        );
    }

    #[test]
    fn real_eu152_spectrum_detects_major_peaks_without_overlapping_duplicates() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/103-GRF-Eu152.xml"
        ))
        .unwrap();
        let y: Vec<f64> = xml
            .lines()
            .filter_map(|l| {
                let t = l.trim();
                let inner = t
                    .strip_prefix("<DataPoint>")?
                    .strip_suffix("</DataPoint>")?;
                inner.parse::<f64>().ok()
            })
            .collect();
        let x: Vec<f64> = (0..y.len())
            .map(|i| {
                let c = i as f64;
                3.704_700_2e-4_f64.mul_add(c * c, 2.369_497_5_f64.mul_add(c, 4.258_309))
            })
            .collect();

        for wl in [11usize, 15, 21] {
            let res = find_peaks(&y, &x, wl).unwrap();
            let centres_kev: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x[c]).collect();
            for expected in [42.0_f64, 125.0, 247.0, 345.0] {
                assert!(
                    centres_kev.iter().any(|&e| (e - expected).abs() < 12.0),
                    "window {wl}: expected peak near {expected} keV, got {centres_kev:?}"
                );
            }
            for i in 0..res.peaks.len() {
                for j in (i + 1)..res.peaks.len() {
                    let (l1, _, r1) = res.peaks[i];
                    let (l2, _, r2) = res.peaks[j];
                    let inter = r1.min(r2).saturating_sub(l1.max(l2));
                    let min_w = (r1 - l1).min(r2 - l2).max(1);
                    assert!(
                        (inter as f64 / min_w as f64) < 0.8,
                        "window {wl}: duplicate overlapping ROIs {:?} and {:?}",
                        res.peaks[i],
                        res.peaks[j]
                    );
                }
            }
        }
    }

    #[test]
    fn real_hpge_eu152_spectrum_detects_narrow_peaks() {
        let tka = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/HPGeEU152.TKA"
        ))
        .unwrap();
        let y_hpge: Vec<f64> = tka
            .lines()
            .skip(2)
            .filter_map(|l| l.trim().parse::<f64>().ok())
            .collect();
        let x_hpge: Vec<f64> = (0..y_hpge.len()).map(|i| i as f64).collect();
        let res = find_peaks(&y_hpge, &x_hpge, 7).unwrap();
        assert!(
            res.peaks.len() >= 15,
            "expected >= 15 sharp Eu-152 peaks on HPGe (wl=7), got {} ({})",
            res.peaks.len(),
            res.log_info
        );
    }

    #[test]
    fn multiscale_config_recovers_narrow_hpge_peaks_and_close_doublets_in_mev() {
        let n = 1024usize;
        // Calibrated in MeV (0..1.024 MeV, 0.001 MeV/ch) — breaks legacy hardcoded 25.0 & 5.0!
        let x_mev: Vec<f64> = (0..n).map(|i| i as f64 * 0.001).collect();
        let x_kev: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let x_shifted: Vec<f64> = (0..n).map(|i| i as f64 - 500.0).collect();

        let mut y = vec![1.0_f64; n];
        // Four isolated singlets + one close doublet 3 keV (3 ch -> 8 ch) apart
        for &(mu_ch, amp, sig_ch) in &[
            (80.0_f64, 500.0_f64, 1.4_f64),
            (250.0, 700.0, 1.5),
            (500.0, 600.0, 1.7),
            (507.5, 450.0, 1.7),
            (820.0, 550.0, 2.0),
        ] {
            for (i, yi) in y.iter_mut().enumerate() {
                let z = (i as f64 - mu_ch) / sig_ch;
                *yi = amp.mul_add((-0.5 * z * z).exp(), *yi);
            }
        }
        for yi in &mut y {
            *yi = yi.round();
        }

        let cfg = PeakFinderConfig::default();
        let res_mev = find_peaks_with_config(&y, &x_mev, &cfg).unwrap();
        let res_kev = find_peaks_with_config(&y, &x_kev, &cfg).unwrap();
        let res_shift = find_peaks_with_config(&y, &x_shifted, &cfg).unwrap();

        assert!(res_mev.diagnostics.is_multiscale());
        assert_eq!(
            res_mev.peaks.len(),
            5,
            "expected all 5 peaks in MeV, got {:?}",
            res_mev.peaks
        );
        assert_eq!(
            res_mev.peaks, res_kev.peaks,
            "MeV vs keV ROI indices must be identical"
        );
        assert_eq!(
            res_mev.peaks, res_shift.peaks,
            "shifted axis ROI indices must be identical"
        );
    }

    #[test]
    fn multiscale_config_handles_negative_bkg_sub_counts_with_variance() {
        let n = 512usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * 2.0).collect();
        let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
        let mut next_norm = || -> f64 {
            let mut s = 0.0;
            for _ in 0..6 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                s += ((seed >> 33) as f64) / ((1u64 << 31) as f64);
            }
            (s - 3.0) * std::f64::consts::SQRT_2
        };

        let mut y_net = Vec::with_capacity(n);
        let mut var = Vec::with_capacity(n);
        for i in 0..n {
            let bg = 50.0_f64;
            let sig = 280.0 * (-0.5 * ((i as f64 - 220.0) / 4.0).powi(2)).exp();
            // Live-time-subtracted fg - bg -> mean = sig, variance = fg + bg = sig + 2*bg
            let v = 2.0_f64.mul_add(bg, sig);
            let yn = next_norm().mul_add(v.sqrt(), sig);
            y_net.push(yn);
            var.push(v);
        }
        assert!(y_net.iter().any(|&v| v < 0.0));

        let cfg = PeakFinderConfig {
            variance: Some(&var),
            ..PeakFinderConfig::default()
        };
        let res = find_peaks_with_config(&y_net, &x, &cfg).unwrap();
        assert_eq!(
            res.peaks.len(),
            1,
            "expected 1 peak on Skellam net spectrum, got {:?}",
            res.peaks
        );
        assert!(res.peaks[0].1.abs_diff(220) <= 2);
    }

    #[test]
    fn sub_sparrow_blend_splits_when_enabled_and_preserves_singlet() {
        let n = 800usize;
        let x: Vec<f64> = (0..n).map(|i| (i as f64).mul_add(2.5, 10.0)).collect();
        // Resolution law: sigma_E(E) = 2.5 + 0.52 * sqrt(E) -> ~19.7 keV at 1100 keV
        // so Eu-152 1085.8 + 1112.1 keV has sub-Sparrow separation 1.33 * sigma (< 2.0 * sigma).
        let sig_e = |e: f64| 0.52_f64.mul_add(e.sqrt(), 2.5);

        let mut y = vec![30.0_f64; n];
        // Singlet anchors at 120, 350, 780, 1410 keV
        for &(e0, amp) in &[
            (120.0_f64, 2500.0_f64),
            (350.0, 1800.0),
            (780.0, 600.0),
            (1410.0, 500.0),
        ] {
            let s = sig_e(e0);
            for (i, &xi) in x.iter().enumerate() {
                let z = (xi - e0) / s;
                y[i] = amp.mul_add((-0.5 * z * z).exp(), y[i]);
            }
        }
        // Unresolved sub-Sparrow Eu-152 doublet: 1086 + 1112 keV (sep = 26 keV ~ 1.33 * sigma)
        for &(e0, amp) in &[(1085.8_f64, 420.0_f64), (1112.1, 520.0)] {
            let s = sig_e(e0);
            for (i, &xi) in x.iter().enumerate() {
                let z = (xi - e0) / s;
                y[i] = amp.mul_add((-0.5 * z * z).exp(), y[i]);
            }
        }
        for yi in &mut y {
            *yi = yi.round();
        }

        let res_split = find_peaks_with_config(&y, &x, &PeakFinderConfig::default()).unwrap();
        let res_nosplit = find_peaks_with_config(
            &y,
            &x,
            &PeakFinderConfig {
                split_blends: false,
                ..PeakFinderConfig::default()
            },
        )
        .unwrap();

        assert_eq!(
            res_nosplit.peaks.len(),
            5,
            "without blend split expected 5 ROIs, got {:?}",
            res_nosplit.peaks
        );
        assert_eq!(
            res_split.peaks.len(),
            6,
            "with blend split expected 6 ROIs (1086+1112 split), got {:?}",
            res_split.peaks
        );

        // Verify valid ordering and <= 0.5 overlap invariant across all pairs
        for &(l, c, r) in &res_split.peaks {
            assert!(l < c && c < r);
        }
        for i in 0..res_split.peaks.len() {
            for j in (i + 1)..res_split.peaks.len() {
                let (l1, _, r1) = res_split.peaks[i];
                let (l2, _, r2) = res_split.peaks[j];
                let inter = r1.min(r2).saturating_sub(l1.max(l2));
                let min_w = (r1 - l1).min(r2 - l2).max(1);
                assert!((inter as f64 / min_w as f64) <= 0.5);
            }
        }
    }

    #[test]
    fn multiscale_recovers_low_energy_peak_after_lld_valley_without_lld_false_positive() {
        let n = 1024usize;
        let x: Vec<f64> = (0..n).map(|i| (i as f64).mul_add(2.8, -13.0)).collect();
        let mut y = vec![0.0_f64; n];

        for (i, &e) in x.iter().enumerate() {
            if i < 10 {
                continue; // Hardware LLD cutoff below ch 10 (~15 keV)
            }
            // Steep LLD electronic turn-on spike at ch 12 (~20.6 keV) dropping into ch 16 valley (~32 keV)
            let lld_spike = 1_650.0 * (-0.5 * ((i as f64 - 12.0) / 1.3).powi(2)).exp();
            // High Compton/skyshine continuum (~4800 -> 3200 cts) so right flank stays > 0.55 * apex,
            // plus a low-E dip near the ~32 keV housing/window absorption valley (~2100 cts)
            let window_att =
                (-0.58_f64).mul_add((-((e - 18.0).max(0.0) / 36.0).powi(2)).exp(), 1.0);
            let continuum = if i >= 11 {
                (window_att * 4_900.0).mul_add((-(e - 15.0).max(0.0) / 380.0).exp(), 25.0)
            } else {
                10.0
            };
            // Composite low-energy K X-ray + backscatter peak (~75-95 keV) with broad right shoulder
            let xray_alpha = 2_400.0 * (-0.5 * ((e - 77.0) / 15.0).powi(2)).exp();
            let xray_beta = 1_850.0 * (-0.5 * ((e - 93.0) / 21.0).powi(2)).exp();
            let skyshine = 1_350.0 * (-0.5 * ((e - 124.0) / 30.0).powi(2)).exp();

            // Higher-energy monoenergetic calibration photopeaks
            let p239 = 550.0 * (-0.5 * ((e - 239.0) / 10.5).powi(2)).exp();
            let p609 = 480.0 * (-0.5 * ((e - 609.0) / 20.0).powi(2)).exp();
            let p1461 = 620.0 * (-0.5 * ((e - 1461.0) / 36.0).powi(2)).exp();
            let p2615 = 340.0 * (-0.5 * ((e - 2615.0) / 52.0).powi(2)).exp();

            let raw = continuum
                + lld_spike
                + xray_alpha
                + xray_beta
                + skyshine
                + p239
                + p609
                + p1461
                + p2615;
            let turn_on = if i == 10 {
                0.01
            } else if i == 11 {
                0.35
            } else {
                1.0
            };
            y[i] = (raw * turn_on).round();
        }

        let res = find_peaks_with_config(&y, &x, &PeakFinderConfig::default()).unwrap();
        let centres_kev: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x[c]).collect();

        // Must NOT trigger on the ~20 keV LLD spike (ch 11..14)
        assert!(
            res.peaks.iter().all(|&(_, c, _)| x[c] > 55.0),
            "unexpected LLD spike false positive in {centres_kev:?}"
        );

        // Must recover a single clean ROI on the ~75-95 keV peak starting near the ~28-42 keV valley
        let low_rois: Vec<(usize, usize, usize)> = res
            .peaks
            .iter()
            .copied()
            .filter(|&(_, c, _)| (65.0..=110.0).contains(&x[c]))
            .collect();
        assert_eq!(
            low_rois.len(),
            1,
            "expected 1 clean ROI on ~75-95 keV peak after LLD valley, got {low_rois:?} (centres={centres_kev:?})"
        );
        let (l0, _, r0) = low_rois[0];
        assert!(
            (25.0..=45.0).contains(&x[l0]),
            "expected low-E ROI left bound near ~32 keV valley, got {:.1} keV (ch {l0})",
            x[l0]
        );
        assert!(
            (130.0..=185.0).contains(&x[r0]),
            "expected low-E ROI right bound on right flank (~130-185 keV), got {:.1} keV (ch {r0})",
            x[r0]
        );

        // Mismatched x/y slice lengths must return an explicit LengthMismatch error.
        let mismatch = find_peaks_with_config(&y, &x[..n - 1], &PeakFinderConfig::default());
        assert_eq!(
            mismatch,
            Err(PeakFinderError::LengthMismatch {
                y_len: n,
                x_len: n - 1,
            })
        );
    }

    #[test]
    fn find_peaks_with_config_rejects_invalid_inputs_and_empty_noise() {
        let x: Vec<f64> = (0..64).map(|i| i as f64).collect();
        let y = vec![10.0; 64];
        let cfg = PeakFinderConfig::default();

        // Variance length mismatch
        let short_var = vec![10.0; 32];
        assert_eq!(
            find_peaks_with_config(
                &y,
                &x,
                &PeakFinderConfig {
                    variance: Some(&short_var),
                    ..cfg
                },
            ),
            Err(PeakFinderError::VarianceLengthMismatch {
                variance_len: 32,
                spectrum_len: 64,
            })
        );

        // Non-finite y, x, and variance
        let mut y_nan = y.clone();
        y_nan[10] = f64::NAN;
        assert_eq!(
            find_peaks_with_config(&y_nan, &x, &cfg),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_y",
            })
        );

        let mut x_inf = x.clone();
        x_inf[20] = f64::INFINITY;
        assert_eq!(
            find_peaks_with_config(&y, &x_inf, &cfg),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_x",
            })
        );

        let mut var_nan = vec![10.0; 64];
        var_nan[5] = f64::NAN;
        assert_eq!(
            find_peaks_with_config(
                &y,
                &x,
                &PeakFinderConfig {
                    variance: Some(&var_nan),
                    ..cfg
                },
            ),
            Err(PeakFinderError::NonFiniteInput { field: "variance" })
        );

        // Non-monotonic (descending) x axis
        let x_desc: Vec<f64> = (0..64).rev().map(|i| i as f64).collect();
        assert_eq!(
            find_peaks_with_config(&y, &x_desc, &cfg),
            Err(PeakFinderError::NonMonotonicX)
        );

        // Flat /zero spectra must produce zero peaks cleanly
        let zeros = vec![0.0; 128];
        let x128: Vec<f64> = (0..128).map(|i| i as f64).collect();
        let res_zero = find_peaks_with_config(&zeros, &x128, &cfg).unwrap();
        assert!(res_zero.peaks.is_empty());

        let flat = vec![50.0; 128];
        let res_flat = find_peaks_with_config(&flat, &x128, &cfg).unwrap();
        assert!(res_flat.peaks.is_empty());
    }

    #[test]
    fn rejects_duplicate_x_and_negative_variance_while_allowing_zero_variance() {
        let x: Vec<f64> = (0..64).map(|i| i as f64).collect();
        let mut x_dup = x.clone();
        x_dup[15] = x_dup[14];
        let y = vec![10.0; 64];
        let cfg = PeakFinderConfig::default();
        assert_eq!(
            find_peaks_with_config(&y, &x_dup, &cfg),
            Err(PeakFinderError::NonMonotonicX)
        );

        let mut neg_var = vec![4.0; 64];
        neg_var[7] = -0.1;
        assert_eq!(
            find_peaks_with_config(
                &y,
                &x,
                &PeakFinderConfig {
                    variance: Some(&neg_var),
                    ..cfg
                },
            ),
            Err(PeakFinderError::NegativeVariance)
        );

        // Zero variance in zero-count background-subtracted channels remains valid.
        let zero_var = vec![0.0; 64];
        let zeros = vec![0.0; 64];
        let res = find_peaks_with_config(
            &zeros,
            &x,
            &PeakFinderConfig {
                variance: Some(&zero_var),
                ..cfg
            },
        )
        .unwrap();
        assert!(res.peaks.is_empty());
    }

    #[test]
    fn multiscale_recovers_same_peaks_under_2x_rebinning() {
        let n_fine = 1024usize;
        let x_fine: Vec<f64> = (0..n_fine).map(|i| i as f64 * 2.5).collect();
        let peaks_e: &[(f64, f64, f64)] = &[
            (300.0, 12.0, 900.0),
            (662.0, 18.0, 1400.0),
            (1173.0, 24.0, 800.0),
            (1461.0, 27.0, 650.0),
        ];
        let y_fine: Vec<f64> = x_fine
            .iter()
            .map(|&e| {
                let bkg = 180.0_f64.mul_add((-e / 900.0).exp(), 20.0);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu, s, a)| a * (-0.5 * ((e - mu) / s).powi(2)).exp())
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        // 2x rebinning: sum adjacent count pairs and average adjacent bin centres.
        let n_coarse = n_fine / 2;
        let x_coarse: Vec<f64> = (0..n_coarse)
            .map(|i| 0.5 * (x_fine[2 * i] + x_fine[2 * i + 1]))
            .collect();
        let y_coarse: Vec<f64> = (0..n_coarse)
            .map(|i| y_fine[2 * i] + y_fine[2 * i + 1])
            .collect();

        let cfg = PeakFinderConfig::default();
        let res_fine = find_peaks_with_config(&y_fine, &x_fine, &cfg).unwrap();
        let res_coarse = find_peaks_with_config(&y_coarse, &x_coarse, &cfg).unwrap();

        assert_eq!(res_fine.peaks.len(), peaks_e.len());
        assert_eq!(res_coarse.peaks.len(), peaks_e.len());

        for (&(_, cf, _), &(_, cc, _)) in res_fine.peaks.iter().zip(res_coarse.peaks.iter()) {
            assert!(
                (x_fine[cf] - x_coarse[cc]).abs() <= 6.0,
                "2x rebinned centroid drifted: fine={:.1} vs coarse={:.1}",
                x_fine[cf],
                x_coarse[cc]
            );
        }

        // 4x rebinning (256 channels): verify scale-invariant heuristics keep recovering all peaks.
        let n_q = n_fine / 4;
        let x_q: Vec<f64> = (0..n_q)
            .map(|i| {
                0.25 * (x_fine[4 * i] + x_fine[4 * i + 1] + x_fine[4 * i + 2] + x_fine[4 * i + 3])
            })
            .collect();
        let y_q: Vec<f64> = (0..n_q)
            .map(|i| y_fine[4 * i] + y_fine[4 * i + 1] + y_fine[4 * i + 2] + y_fine[4 * i + 3])
            .collect();
        let res_q = find_peaks_with_config(&y_q, &x_q, &cfg).unwrap();
        assert_eq!(res_q.peaks.len(), peaks_e.len());
        for (&(_, cf, _), &(_, cq, _)) in res_fine.peaks.iter().zip(res_q.peaks.iter()) {
            assert!(
                (x_fine[cf] - x_q[cq]).abs() <= 12.0,
                "4x rebinned centroid drifted: fine={:.1} vs 4x={:.1}",
                x_fine[cf],
                x_q[cq]
            );
        }

        // Verify exposed self-calibrated resolution curve accurately tracks the synthetic law.
        let res_model = res_fine
            .resolution
            .expect("multiscale result must expose SelfCalibratedResolution");
        assert_eq!(
            res_model.kind(),
            super::super::ResolutionModelKind::Calibrated
        );
        assert!(res_model.anchor_count() >= 4);
        assert!(res_model.n_eff() > 1.0);
        assert!(
            (res_model.predict_sigma_x(662.0) - 18.0).abs() < 2.0,
            "expected sigma_x(662) ≈ 18.0, got {:.2}",
            res_model.predict_sigma_x(662.0)
        );
    }

    #[test]
    fn high_lld_spectrum_preserves_affine_invariance_and_resolution_accuracy() {
        let n = 1024usize;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * 2.5).collect();
        // High LLD cutoff: first 150 channels (375 keV) are zero.
        let peaks_e: &[(f64, f64, f64)] = &[
            (662.0, 16.0, 1200.0),
            (1173.0, 22.0, 900.0),
            (1461.0, 25.0, 800.0),
            (2200.0, 30.0, 600.0),
        ];
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, &e)| {
                if i < 150 {
                    return 0.0;
                }
                let bkg = 100.0_f64.mul_add((-e / 1200.0).exp(), 15.0);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu, s, a)| a * (-0.5 * ((e - mu) / s).powi(2)).exp())
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        let x_shifted: Vec<f64> = x.iter().map(|&v| v.mul_add(1e-3, -0.5)).collect();
        let cfg = PeakFinderConfig::default();
        let r_kev = find_peaks_with_config(&y, &x, &cfg).unwrap();
        let r_mev_shift = find_peaks_with_config(&y, &x_shifted, &cfg).unwrap();

        assert_eq!(r_kev.peaks.len(), 4);
        assert_eq!(r_kev.peaks, r_mev_shift.peaks);

        let m_kev = r_kev.resolution.expect("resolution should be calibrated");
        let m_mev = r_mev_shift
            .resolution
            .expect("resolution should be calibrated");
        assert!((m_kev.predict_sigma_x(1173.0) - 22.0).abs() < 2.0);
        let sig_mev_in_kev = m_mev.predict_sigma_x(1173.0_f64.mul_add(1e-3, -0.5)) * 1e3;
        assert!((sig_mev_in_kev - m_kev.predict_sigma_x(1173.0)).abs() < 1e-6);
    }

    #[test]
    fn multiscale_handles_nonlinear_quadratic_energy_calibration() {
        let n = 1024usize;
        // Strongly non-linear quadratic calibration: dx grows from 1.4 to 3.85 keV/ch (~2.75x).
        let x: Vec<f64> = (0..n)
            .map(|i| {
                let c = i as f64;
                0.0012_f64.mul_add(c * c, 1.4_f64.mul_add(c, 5.0))
            })
            .collect();
        let peaks_e: &[(f64, f64)] = &[
            (220.0, 950.0),
            (662.0, 1300.0),
            (1332.0, 850.0),
            (2100.0, 600.0),
        ];
        let true_sig_e = |e: f64| 0.35_f64.mul_add(e, 16.0).sqrt();

        let y: Vec<f64> = x
            .iter()
            .map(|&e| {
                let bkg = 140.0_f64.mul_add((-e / 1000.0).exp(), 18.0);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu, a)| {
                        let s = true_sig_e(mu);
                        a * (-0.5 * ((e - mu) / s).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        let res = find_peaks_with_config(&y, &x, &PeakFinderConfig::default()).unwrap();
        assert_eq!(
            res.peaks.len(),
            peaks_e.len(),
            "expected all 4 peaks on non-linear x axis, got {:?}",
            res.peaks
        );
        for (&(_, c, _), &(mu, _)) in res.peaks.iter().zip(peaks_e.iter()) {
            assert!(
                (x[c] - mu).abs() <= 6.0,
                "non-linear centroid mismatch: got {:.1}, expected {mu:.1}",
                x[c]
            );
        }
        let model = res.resolution.expect("resolution should be calibrated");
        assert!(
            (model.predict_sigma_x(1332.0) - true_sig_e(1332.0)).abs() < 3.0,
            "non-linear resolution prediction drifted: got {:.2}, true {:.2}",
            model.predict_sigma_x(1332.0),
            true_sig_e(1332.0)
        );
    }

    #[test]
    fn multiscale_recovers_peaks_across_truncated_and_extended_energy_ranges() {
        let cfg = PeakFinderConfig::default();

        // 1. Truncated 0..1024 keV spectrum (4 peaks inside 1 MeV span).
        let x_trunc: Vec<f64> = (0..1024).map(|i| i as f64).collect();
        let peaks_trunc: &[(f64, f64, f64)] = &[
            (122.0, 5.5, 1100.0),
            (344.0, 8.0, 950.0),
            (662.0, 10.5, 1200.0),
            (880.0, 12.0, 700.0),
        ];
        let y_trunc: Vec<f64> = x_trunc
            .iter()
            .map(|&e| {
                let bkg = 120.0_f64.mul_add((-e / 450.0).exp(), 20.0);
                let sig: f64 = peaks_trunc
                    .iter()
                    .map(|&(mu, s, a)| a * (-0.5 * ((e - mu) / s).powi(2)).exp())
                    .sum();
                (bkg + sig).round()
            })
            .collect();
        let res_trunc = find_peaks_with_config(&y_trunc, &x_trunc, &cfg).unwrap();
        assert_eq!(res_trunc.peaks.len(), peaks_trunc.len());

        // 2. Extended 0..6144 keV spectrum (same low-E peaks occupy only the bottom ~15% of span).
        let x_ext: Vec<f64> = (0..1024).map(|i| i as f64 * 6.0).collect();
        let peaks_ext: &[(f64, f64, f64)] = &[
            (344.0, 18.0, 1100.0),
            (662.0, 24.0, 1200.0),
            (1461.0, 34.0, 900.0),
            (4438.0, 55.0, 750.0),
        ];
        let y_ext: Vec<f64> = x_ext
            .iter()
            .map(|&e| {
                let bkg = 120.0_f64.mul_add((-e / 1800.0).exp(), 15.0);
                let sig: f64 = peaks_ext
                    .iter()
                    .map(|&(mu, s, a)| a * (-0.5 * ((e - mu) / s).powi(2)).exp())
                    .sum();
                (bkg + sig).round()
            })
            .collect();
        let res_ext = find_peaks_with_config(&y_ext, &x_ext, &cfg).unwrap();
        assert_eq!(res_ext.peaks.len(), peaks_ext.len());
    }
}
