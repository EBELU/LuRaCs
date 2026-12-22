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

/// Anscombe transform constant (`3/8`) for stabilizing Poisson variance.
const ANSCOMBE_OFFSET: f64 = 0.375;
/// MAD multiplier for 1st-derivative flank extrema.
const D1_SIGMA_THRESHOLD: f64 = 1.0;
/// MAD multiplier for 2nd-derivative peak-centre minima.
const D2_SIGMA_THRESHOLD: f64 = 2.0;
/// Consistency factor converting MAD to a Gaussian standard deviation (`Φ⁻¹(3/4)`).
const MAD_NORMAL_SCALE: f64 = 0.6745;
/// Minimum channel separation between candidate centres before fitting.
const MIN_PEAK_SEPARATION: usize = 2;

/// Polynomial degree used for Savitzky-Golay 1st and 2nd derivative filters.
const SAVGOL_POLYORDER: usize = 3;

/// Convenience `Result` alias for [`PeakFinderError`].
pub type PeakResult<T> = Result<T, PeakFinderError>;

/// Validated peak region-of-interest indices `(left_edge_point, centre, right_edge_point)`.
pub type PeakRoi = (usize, usize, usize);

/// Configuration for [`find_peaks_with_config`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakFinderConfig<'cfg> {
    /// Optional manual Savitzky–Golay channel window override (`None` selects automatic multi-scale search).
    pub manual_window_length: Option<usize>,
    /// Detection significance threshold in sigma units (default `4.0`).
    pub sensitivity_sigma: f64,
    /// Whether to attempt width-constrained 2-Gaussian splitting on broadened sub-Sparrow blends.
    pub split_blends: bool,
    /// Optional per-channel count variance `Var(y_i)` (e.g., from live-time-scaled background subtraction).
    pub variance: Option<&'cfg [f64]>,
}

/// Errors returned by peak-detection entry points.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PeakFinderError {
    /// `spectrum_y` and `spectrum_x` have different lengths.
    #[error("spectrum_y length ({y_len}) does not match spectrum_x length ({x_len})")]
    LengthMismatch {
        /// Length of `spectrum_x`.
        x_len: usize,
        /// Length of `spectrum_y`.
        y_len: usize,
    },
    /// `config.variance` contains negative values.
    #[error("variance contains negative values")]
    NegativeVariance,
    /// An input slice contains `NaN` or infinite values.
    #[error("{field} contains non-finite (NaN or infinite) values")]
    NonFiniteInput {
        /// Name of the offending input slice.
        field: &'static str,
    },
    /// `spectrum_x` is not strictly increasing.
    #[error("spectrum_x must be strictly increasing")]
    NonMonotonicX,
    /// Savitzky–Golay or rolling-window parameter error.
    #[error(transparent)]
    Savgol(#[from] SavgolError),
    /// `config.variance` length does not match `spectrum_y`.
    #[error("variance length ({variance_len}) does not match spectrum length ({spectrum_len})")]
    VarianceLengthMismatch {
        /// Length of `spectrum_y`.
        spectrum_len: usize,
        /// Length of the supplied variance slice.
        variance_len: usize,
    },
}

/// Output of a peak-detection run, including accepted ROIs and diagnostic traces.
#[derive(Debug, Clone, PartialEq)]
pub struct PeakFinderResult {
    /// Mode-specific diagnostic traces (multi-scale continuum/SNR or Savitzky–Golay derivatives).
    pub diagnostics: PeakSearchDiagnostics,
    /// Human-readable summary of the discriminator step.
    pub log_info: String,
    /// Accepted peaks as `(left_edge_point, centre, right_edge_point)`.
    pub peaks: Vec<PeakRoi>,
    /// Self-calibrated detector resolution model inferred during discrimination.
    pub resolution: Option<SelfCalibratedResolution>,
}

/// Diagnostic channel-aligned traces produced alongside peak detection.
#[derive(Debug, Clone, PartialEq)]
pub enum PeakSearchDiagnostics {
    /// Manual Savitzky–Golay derivative traces.
    ManualSavgol {
        /// First derivative of the variance-stabilized spectrum.
        d1: Vec<f64>,
        /// Second derivative of the variance-stabilized spectrum.
        d2: Vec<f64>,
    },
    /// Automatic multi-scale search traces.
    Multiscale {
        /// Adaptive LLS-SNIP continuum estimate per channel.
        continuum: Vec<f64>,
        /// Negated maximum matched-filter SNR (`-max_scale_snr`) per channel.
        neg_snr: Vec<f64>,
    },
}

impl Default for PeakFinderConfig<'_> {
    fn default() -> Self {
        Self {
            manual_window_length: None,
            sensitivity_sigma: 4.0_f64,
            split_blends: true,
            variance: None,
        }
    }
}

impl PeakSearchDiagnostics {
    /// Consumes `self` and returns the `(primary, secondary)` diagnostic trace vectors.
    #[must_use]
    pub fn into_traces(self) -> (Vec<f64>, Vec<f64>) {
        match self {
            Self::ManualSavgol { d1, d2 } => (d1, d2),
            Self::Multiscale { continuum, neg_snr } => (continuum, neg_snr),
        }
    }

    /// Returns `true` when produced by the automatic multi-scale pipeline.
    #[must_use]
    pub const fn is_multiscale(&self) -> bool {
        matches!(self, Self::Multiscale { .. })
    }

    /// Borrows the `(primary, secondary)` diagnostic traces regardless of mode.
    #[must_use]
    pub fn traces(&self) -> (&[f64], &[f64]) {
        match self {
            Self::ManualSavgol { d1, d2 } => (d1, d2),
            Self::Multiscale { continuum, neg_snr } => (continuum, neg_snr),
        }
    }
}

/// Applies the Anscombe variance-stabilizing transform `2 * sqrt(max(y_i, 0) + 3/8)` to Poisson counts.
///
/// Maps Poisson noise (whose variance scales with `y_i`) to approximately
/// unit-variance Gaussian noise across all energies.
#[must_use]
pub fn anscombe_transform(y: &[f64]) -> Vec<f64> {
    y.iter()
        .map(|&val| 2.0_f64 * (val.max(0.0_f64) + ANSCOMBE_OFFSET).sqrt())
        .collect()
}

/// Retains only peaks separated from the previous kept peak by more than `min_sep` channels.
#[must_use]
pub fn enforce_min_separation(peaks: &[usize], min_sep: usize) -> Vec<usize> {
    let mut filtered: Vec<usize> = Vec::new();
    for &peak_idx in peaks {
        match filtered.last() {
            None => filtered.push(peak_idx),
            Some(&last) if peak_idx.saturating_sub(last) > min_sep => filtered.push(peak_idx),
            _ => {}
        }
    }
    filtered
}

/// Suppresses weaker neighboring 2nd-derivative minima within `min_sep` channels strongest-first.
///
/// Candidates with more negative `d2[p]` (stronger peak curvature) take priority.
/// Returns kept indices sorted in ascending channel order.
#[must_use]
pub fn enforce_min_separation_by_strength(
    peaks: &[usize],
    d2: &[f64],
    min_sep: usize,
) -> Vec<usize> {
    let mut order: Vec<usize> = peaks.to_vec();
    order.sort_by(|&idx_a, &idx_b| {
        let va = d2.get(idx_a).copied().unwrap_or(0.0_f64);
        let vb = d2.get(idx_b).copied().unwrap_or(0.0_f64);
        va.total_cmp(&vb)
    });

    let mut kept: Vec<usize> = Vec::new();
    for peak_idx in order {
        if kept
            .iter()
            .all(|&kept_idx| peak_idx.abs_diff(kept_idx) > min_sep)
        {
            kept.push(peak_idx);
        }
    }
    kept.sort_unstable();
    kept
}

/// Detects and validates gamma-ray peaks using a manual Savitzky–Golay window of `window_length` channels.
///
/// `window_length` must be odd and `>= 5`.
///
/// # Errors
///
/// - Returns [`PeakFinderError::LengthMismatch`], [`PeakFinderError::NonFiniteInput`],
///   or [`PeakFinderError::NonMonotonicX`] if `spectrum_y` or `spectrum_x` is invalid.
/// - Returns [`PeakFinderError::Savgol`] if `window_length` is invalid or too large for the spectrum.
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
    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&val| val < 0.0_f64);
    let stabilized: Vec<f64> = match config.variance {
        Some(var_slice) if var_slice.len() == spectrum_y.len() => spectrum_y
            .iter()
            .zip(var_slice.iter())
            .map(|(&yi, &vi)| yi / vi.max(1.0_f64).sqrt())
            .collect(),
        _ if is_net_or_var => spectrum_y.to_vec(),
        _ => anscombe_transform(spectrum_y),
    };

    // 2. Smooth 1st and 2nd derivatives via cubic Savitzky-Golay filter.
    let (d1, _) = savgol_filter(&stabilized, window_length, SAVGOL_POLYORDER, 1)?;
    let (d2, _) = savgol_filter(&stabilized, window_length, SAVGOL_POLYORDER, 2)?;

    // 3. Threshold extrema and suppress weak neighbouring candidates.
    let d2_sigma = if config.sensitivity_sigma.is_finite() {
        (0.5_f64 * config.sensitivity_sigma).max(1.5_f64)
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
            centre,
            left,
            right,
            sigma_est: None,
            sigma_pred: None,
        })
        .collect();

    // 4. Fit, validate, deduplicate, and refine ROI bounds.
    let (mut accepted, log_info, resolution) =
        discriminate_candidates(spectrum_y, spectrum_x, &candidates, config);
    accepted.sort_by_key(|&(_, centre, _)| centre);

    tracing::debug!(
        candidates = candidates.len(),
        accepted = accepted.len(),
        window_length,
        "Manual-window peak detection completed"
    );

    Ok(PeakFinderResult {
        diagnostics: PeakSearchDiagnostics::ManualSavgol { d1, d2 },
        log_info,
        peaks: accepted,
        resolution,
    })
}

/// Detects and validates gamma-ray peaks in `(spectrum_x, spectrum_y)` according to `config`.
///
/// Uses the automatic multi-scale Mexican-hat + LLS-SNIP pipeline when
/// `config.manual_window_length` is `None`, or the manual Savitzky–Golay derivative
/// pipeline when `Some(window_length)`.
///
/// # Errors
///
/// - Returns [`PeakFinderError::LengthMismatch`] or [`PeakFinderError::VarianceLengthMismatch`]
///   if input slice lengths disagree.
/// - Returns [`PeakFinderError::NonFiniteInput`] if any input contains `NaN` or infinity.
/// - Returns [`PeakFinderError::NegativeVariance`] if `config.variance` contains negative values.
/// - Returns [`PeakFinderError::NonMonotonicX`] if `spectrum_x` is not strictly increasing.
/// - Returns [`PeakFinderError::Savgol`] in manual mode if `window_length` is invalid.
///
/// # Examples
///
/// ```
/// use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};
///
/// let x: Vec<f64> = (0..256).map(|i| i as f64 * 2.0).collect();
/// let y: Vec<f64> = x
///     .iter()
///     .map(|&e| 20.0 + 500.0 * (-0.5 * ((e - 250.0) / 6.0).powi(2)).exp())
///     .collect();
///
/// let res = find_peaks_with_config(&y, &x, &PeakFinderConfig::default())?;
/// assert_eq!(res.peaks.len(), 1);
/// assert!((x[res.peaks[0].1] - 250.0).abs() < 4.0);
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
    accepted.sort_by_key(|&(_, centre, _)| centre);

    tracing::debug!(
        candidates = candidates.len(),
        accepted = accepted.len(),
        sensitivity_sigma = config.sensitivity_sigma,
        "Multi-scale peak detection completed"
    );

    Ok(PeakFinderResult {
        diagnostics: PeakSearchDiagnostics::Multiscale { continuum, neg_snr },
        log_info,
        peaks: accepted,
        resolution,
    })
}

/// Computes a rolling MAD-based noise threshold with odd `window_length`, one value per sample.
///
/// # Errors
///
/// Returns [`PeakFinderError::Savgol`] with [`SavgolError::EvenWindow`] if `window_length` is even.
pub fn local_mad_threshold(x: &[f64], window_length: usize, sigma: f64) -> PeakResult<Vec<f64>> {
    if window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length).into());
    }
    let radius = window_length / 2;
    let len = x.len();
    let mut threshold = vec![0.0_f64; len];
    for (idx, threshold_i) in threshold.iter_mut().enumerate() {
        let low = idx.saturating_sub(radius);
        let high = idx.saturating_add(radius).saturating_add(1).min(len);
        *threshold_i = mad_threshold(x.get(low..high).unwrap_or(&[]), sigma);
    }
    Ok(threshold)
}

/// Finds strict local maxima in `x`, optionally keeping only values strictly greater than `threshold`.
#[must_use]
pub fn local_maxima(x: &[f64], threshold: Option<f64>) -> Vec<usize> {
    let mut out = Vec::new();
    for (offset, win) in x.windows(3).enumerate() {
        if let [prev, cur, next] = *win
            && cur > prev
            && cur > next
        {
            if let Some(thresh) = threshold
                && !cur
                    .partial_cmp(&thresh)
                    .is_some_and(std::cmp::Ordering::is_gt)
            {
                continue;
            }
            out.push(offset.saturating_add(1));
        }
    }
    out
}

/// Finds strict local minima in `x`, optionally keeping only dips with `-x[i] > threshold`.
#[must_use]
pub fn local_minima(x: &[f64], threshold: Option<f64>) -> Vec<usize> {
    let mut out = Vec::new();
    for (offset, win) in x.windows(3).enumerate() {
        if let [prev, cur, next] = *win
            && cur < prev
            && cur < next
        {
            if let Some(thresh) = threshold
                && !(-cur)
                    .partial_cmp(&thresh)
                    .is_some_and(std::cmp::Ordering::is_gt)
            {
                continue;
            }
            out.push(offset.saturating_add(1));
        }
    }
    out
}

/// Computes a robust MAD-based noise estimate: `sigma * median(|x - median(x)|) / 0.6745`.
#[must_use]
pub fn mad_threshold(x: &[f64], sigma: f64) -> f64 {
    let med = median(x);
    let abs_dev: Vec<f64> = x.iter().map(|val| (val - med).abs()).collect();
    let mad = median(&abs_dev);
    sigma * (mad / MAD_NORMAL_SCALE)
}

/// Applies a sliding-window median filter with odd `window_length` to `x`.
///
/// # Errors
///
/// Returns [`PeakFinderError::Savgol`] with [`SavgolError::EvenWindow`] if `window_length` is even.
pub fn median_filter(x: &[f64], window_length: usize) -> PeakResult<Vec<f64>> {
    if window_length.is_multiple_of(2) {
        return Err(SavgolError::EvenWindow(window_length).into());
    }
    let radius = window_length / 2;
    let len = x.len();
    let mut out = vec![0.0_f64; len];
    for (idx, out_i) in out.iter_mut().enumerate() {
        let low = idx.saturating_sub(radius);
        let high = idx.saturating_add(radius).saturating_add(1).min(len);
        *out_i = median(x.get(low..high).unwrap_or(&[]));
    }
    Ok(out)
}

/// Pairs each candidate peak with its nearest surrounding flank edges and expands by one span per side.
///
/// Returns `(left_edge_point, centre, right_edge_point)` tuples clamped to `0..array_length`.
#[must_use]
pub fn post_process_peaks(
    peaks_idx: &[usize],
    left_edges_idx: &[usize],
    right_edges_idx: &[usize],
    array_length: usize,
) -> Vec<(usize, usize, usize)> {
    let mut regions = Vec::new();
    for &peak_idx in peaks_idx {
        let left = left_edges_idx
            .iter()
            .filter(|&&val| val < peak_idx)
            .max()
            .copied();
        let right = right_edges_idx
            .iter()
            .filter(|&&val| val > peak_idx)
            .min()
            .copied();

        let (Some(left), Some(right)) = (left, right) else {
            continue;
        };

        let span = right.saturating_sub(left);
        let left_edge_point = left.saturating_sub(span);
        let right_edge_point = right
            .saturating_add(span)
            .min(array_length.saturating_sub(1));

        regions.push((left_edge_point, peak_idx, right_edge_point));
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::super::signal_utils::usize_to_f64;
    use super::*;

    #[test]
    fn find_peaks_detects_weak_high_energy_peak_on_noisy_compton_continuum() {
        let len = 512_usize;
        let x_axis: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) * 5.0_f64).collect();
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_unit_normal = || -> f64 {
            let mut sum = 0.0_f64;
            for _ in 0..6_usize {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let unit_u = f64::from(u32::try_from(seed >> 33_u32).unwrap_or(0))
                    / f64::from(1_u32 << 31_u32);
                sum += unit_u;
            }
            (sum - 3.0_f64) * std::f64::consts::SQRT_2
        };

        let counts: Vec<f64> = x_axis
            .iter()
            .map(|&energy| {
                let continuum = 8_000.0_f64.mul_add((-energy / 250.0_f64).exp(), 200.0_f64);
                let p1 = 2_000.0_f64 * (-0.5_f64 * ((energy - 661.7_f64) / 15.0_f64).powi(2)).exp();
                let p2 = 120.0_f64 * (-0.5_f64 * ((energy - 1460.8_f64) / 20.0_f64).powi(2)).exp();
                let mean = continuum + p1 + p2;
                f64::mul_add(next_unit_normal(), mean.sqrt(), mean).max(0.0_f64)
            })
            .collect();

        let res = find_peaks(&counts, &x_axis, 7).unwrap();
        let centres_kev: Vec<f64> = res
            .peaks
            .iter()
            .map(|&(_, centre, _)| x_axis.get(centre).copied().unwrap())
            .collect();

        let has_662 = centres_kev
            .iter()
            .any(|&energy| (energy - 661.7_f64).abs() < 15.0_f64);
        let has_1461 = centres_kev
            .iter()
            .any(|&energy| (energy - 1460.8_f64).abs() < 20.0_f64);
        assert!(
            has_662,
            "expected to detect 661.7 keV peak on noisy continuum, got centres: {centres_kev:?}"
        );
        assert!(
            has_1461,
            "expected to detect weak 1460.8 keV peak on noisy continuum, got centres: {centres_kev:?}"
        );

        for &(left, centre, right) in &res.peaks {
            assert!(
                left < centre && centre < right,
                "invalid ROI ordering: ({left}, {centre}, {right})"
            );
            let width_kev =
                x_axis.get(right).copied().unwrap() - x_axis.get(left).copied().unwrap();
            assert!(
                width_kev > 20.0_f64 && width_kev < 250.0_f64,
                "unexpected ROI width {width_kev} keV for peak at {} keV",
                x_axis.get(centre).copied().unwrap()
            );
        }
    }

    #[test]
    fn find_peaks_keeps_stronger_peak_over_nearby_weak_bump() {
        let len = 200_usize;
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| usize_to_f64(idx).mul_add(2.0_f64, 50.0_f64))
            .collect();
        let mut counts = vec![200.0_f64; len];
        for (idx, yi) in counts.iter_mut().enumerate() {
            let delta = usize_to_f64(idx) - 100.0_f64;
            *yi = 400.0_f64.mul_add((-0.5_f64 * delta * delta / 9.0_f64).exp(), *yi);
        }
        if let Some(slot) = counts.get_mut(97) {
            *slot += 120.0_f64;
        }

        let res = find_peaks(&counts, &x_axis, 5).unwrap();
        assert!(
            res.peaks
                .iter()
                .any(|&(_, centre, _)| centre.abs_diff(100) <= 1),
            "expected strong peak near ch 100 to win over weak ch 97 bump, got: {:?}",
            res.peaks
        );
    }

    #[test]
    fn find_peaks_with_config_rejects_invalid_inputs_and_empty_noise() {
        let x_axis: Vec<f64> = (0..64_usize).map(usize_to_f64).collect();
        let counts = vec![10.0_f64; 64];
        let cfg = PeakFinderConfig::default();

        // Variance length mismatch
        let short_var = vec![10.0_f64; 32];
        assert_eq!(
            find_peaks_with_config(
                &counts,
                &x_axis,
                &PeakFinderConfig {
                    variance: Some(&short_var),
                    ..cfg
                },
            ),
            Err(PeakFinderError::VarianceLengthMismatch {
                spectrum_len: 64,
                variance_len: 32,
            })
        );

        // Non-finite y, x, and variance
        let mut y_nan = counts.clone();
        if let Some(slot) = y_nan.get_mut(10) {
            *slot = f64::NAN;
        }
        assert_eq!(
            find_peaks_with_config(&y_nan, &x_axis, &cfg),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_y",
            })
        );

        let mut x_inf = x_axis.clone();
        if let Some(slot) = x_inf.get_mut(20) {
            *slot = f64::INFINITY;
        }
        assert_eq!(
            find_peaks_with_config(&counts, &x_inf, &cfg),
            Err(PeakFinderError::NonFiniteInput {
                field: "spectrum_x",
            })
        );

        let mut var_nan = vec![10.0_f64; 64];
        if let Some(slot) = var_nan.get_mut(5) {
            *slot = f64::NAN;
        }
        assert_eq!(
            find_peaks_with_config(
                &counts,
                &x_axis,
                &PeakFinderConfig {
                    variance: Some(&var_nan),
                    ..cfg
                },
            ),
            Err(PeakFinderError::NonFiniteInput { field: "variance" })
        );

        // Non-monotonic (descending) x axis
        let x_desc: Vec<f64> = (0..64_usize).rev().map(usize_to_f64).collect();
        assert_eq!(
            find_peaks_with_config(&counts, &x_desc, &cfg),
            Err(PeakFinderError::NonMonotonicX)
        );

        // Flat /zero spectra must produce zero peaks cleanly
        let zeros = vec![0.0_f64; 128];
        let x128: Vec<f64> = (0..128_usize).map(usize_to_f64).collect();
        let res_zero = find_peaks_with_config(&zeros, &x128, &cfg).unwrap();
        assert_eq!(res_zero.peaks, Vec::new());

        let flat = vec![50.0_f64; 128];
        let res_flat = find_peaks_with_config(&flat, &x128, &cfg).unwrap();
        assert_eq!(res_flat.peaks, Vec::new());
    }

    #[test]
    fn high_lld_spectrum_preserves_affine_invariance_and_resolution_accuracy() {
        let len = 1024_usize;
        let x_axis: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) * 2.5_f64).collect();
        // High LLD cutoff: first 150 channels (375 keV) are zero.
        let peaks_e: &[(f64, f64, f64)] = &[
            (662.0_f64, 16.0_f64, 1200.0_f64),
            (1173.0_f64, 22.0_f64, 900.0_f64),
            (1461.0_f64, 25.0_f64, 800.0_f64),
            (2200.0_f64, 30.0_f64, 600.0_f64),
        ];
        let counts: Vec<f64> = x_axis
            .iter()
            .enumerate()
            .map(|(idx, &energy)| {
                if idx < 150 {
                    return 0.0_f64;
                }
                let bkg = 100.0_f64.mul_add((-energy / 1200.0_f64).exp(), 15.0_f64);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu_e, sig_e, amp)| {
                        amp * (-0.5_f64 * ((energy - mu_e) / sig_e).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        let x_shifted: Vec<f64> = x_axis
            .iter()
            .map(|&val| val.mul_add(1e-3_f64, -0.5_f64))
            .collect();
        let cfg = PeakFinderConfig::default();
        let r_kev = find_peaks_with_config(&counts, &x_axis, &cfg).unwrap();
        let r_mev_shift = find_peaks_with_config(&counts, &x_shifted, &cfg).unwrap();

        assert_eq!(r_kev.peaks.len(), 4);
        assert_eq!(r_kev.peaks, r_mev_shift.peaks);

        let m_kev = r_kev.resolution.expect("resolution should be calibrated");
        let m_mev = r_mev_shift
            .resolution
            .expect("resolution should be calibrated");
        assert!((m_kev.predict_sigma_x(1173.0_f64) - 22.0_f64).abs() < 2.0_f64);
        let sig_mev_in_kev =
            m_mev.predict_sigma_x(1173.0_f64.mul_add(1e-3_f64, -0.5_f64)) * 1e3_f64;
        assert!((sig_mev_in_kev - m_kev.predict_sigma_x(1173.0_f64)).abs() < 1e-6_f64);
    }

    #[test]
    fn find_peaks_manual_branches() {
        let x_axis: Vec<f64> = (0..120_usize).map(usize_to_f64).collect();
        assert!(matches!(
            find_peaks(&x_axis, &x_axis, 4),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(4)))
        ));

        // Spectrum with narrow + broad + noisy features to exercise rejection paths
        let mut counts = vec![10.0_f64; 120];
        for (idx, yi) in counts.iter_mut().enumerate() {
            let idx_f = usize_to_f64(idx);
            let d1 = idx_f - 40.0_f64;
            let d2 = idx_f - 80.0_f64;
            *yi = 500.0_f64.mul_add((-0.5_f64 * d1 * d1 / 4.0_f64).exp(), *yi);
            *yi = 300.0_f64.mul_add((-0.5_f64 * d2 * d2 / 6.0_f64).exp(), *yi);
        }
        // Inject a 1-bin spike to trigger sanity/fit rejection
        if let Some(slot) = counts.get_mut(15) {
            *slot = 200.0_f64;
        }
        let res = find_peaks(&counts, &x_axis, 5).unwrap();
        assert!(!res.peaks.is_empty(), "expected non-empty peaks");
        assert!(res.log_info.contains("Peak Candidates:"));

        // Direct edge-case checks for local_maxima, enforce_min_separation, post_process_peaks
        assert_eq!(
            local_maxima(&[0.0_f64, 5.0_f64, 0.0_f64], Some(10.0_f64)),
            Vec::<usize>::new()
        );
        assert_eq!(enforce_min_separation(&[10, 12, 20], 5), vec![10, 20]);
        let post = post_process_peaks(&[5, 50], &[10, 45], &[48, 55], 60);
        assert_eq!(post, vec![(35, 50, 59)]);

        // Narrow/flat/close peaks to exercise sanity, fit-failure, bad-fit, and duplicate rejections
        let mut x2: Vec<f64> = (0..120_usize).map(usize_to_f64).collect();
        let mut y2 = vec![10.0_f64; 120];
        for (idx, yi) in y2.iter_mut().enumerate() {
            let idx_f = usize_to_f64(idx);
            let d1 = idx_f - 50.0_f64;
            let d2 = idx_f - 53.0_f64;
            *yi = 400.0_f64.mul_add((-0.5_f64 * d1 * d1 / 2.0_f64).exp(), *yi);
            *yi = 350.0_f64.mul_add((-0.5_f64 * d2 * d2 / 2.0_f64).exp(), *yi);
        }
        drop(find_peaks(&y2, &x2, 5).unwrap());

        // Force broad peak > 20% width
        for val in &mut x2 {
            *val += 30.0_f64;
        }
        let broad: Vec<f64> = (0..120_usize)
            .map(|idx| {
                let delta = usize_to_f64(idx) - 60.0_f64;
                500.0_f64.mul_add(
                    (-0.5_f64 * delta * delta / (25.0_f64 * 25.0_f64)).exp(),
                    10.0_f64,
                )
            })
            .collect();
        drop(find_peaks(&broad, &x2, 5).unwrap());
    }

    #[test]
    fn local_mad_and_median_filter_edge_cases() {
        assert!(matches!(
            local_mad_threshold(&[1.0_f64, 2.0_f64, 3.0_f64], 2, 1.0_f64),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(2)))
        ));
        let mad = local_mad_threshold(
            &[
                1.0_f64, 2.0_f64, 1.0_f64, 10.0_f64, 1.0_f64, 2.0_f64, 1.0_f64,
            ],
            3,
            2.0_f64,
        )
        .unwrap();
        assert_eq!(mad.len(), 7);

        assert!(matches!(
            median_filter(&[1.0_f64, 2.0_f64, 3.0_f64], 4),
            Err(PeakFinderError::Savgol(SavgolError::EvenWindow(4)))
        ));
        let med = median_filter(&[1.0_f64, 100.0_f64, 1.0_f64, 1.0_f64, 1.0_f64], 3).unwrap();
        let med_tail = med
            .get(1..)
            .ok_or("median_filter output too short")
            .unwrap();
        assert_eq!(med_tail, &[1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64]);
    }

    #[test]
    fn multiscale_config_handles_negative_bkg_sub_counts_with_variance() {
        let len = 512_usize;
        let x_axis: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) * 2.0_f64).collect();
        let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
        let mut next_norm = || -> f64 {
            let mut sum = 0.0_f64;
            for _ in 0..6_usize {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                sum += f64::from(u32::try_from(seed >> 33_u32).unwrap_or(0))
                    / f64::from(1_u32 << 31_u32);
            }
            (sum - 3.0_f64) * std::f64::consts::SQRT_2
        };

        let mut y_net = Vec::with_capacity(len);
        let mut var = Vec::with_capacity(len);
        for idx in 0..len {
            let bg = 50.0_f64;
            let sig =
                280.0_f64 * (-0.5_f64 * ((usize_to_f64(idx) - 220.0_f64) / 4.0_f64).powi(2)).exp();
            // Live-time-subtracted fg - bg -> mean = sig, variance = fg + bg = sig + 2*bg
            let var_i = 2.0_f64.mul_add(bg, sig);
            let yn = next_norm().mul_add(var_i.sqrt(), sig);
            y_net.push(yn);
            var.push(var_i);
        }
        assert!(y_net.iter().any(|&val| val < 0.0_f64));

        let cfg = PeakFinderConfig {
            variance: Some(&var),
            ..PeakFinderConfig::default()
        };
        let res = find_peaks_with_config(&y_net, &x_axis, &cfg).unwrap();
        assert_eq!(
            res.peaks.len(),
            1,
            "expected 1 peak on Skellam net spectrum, got {:?}",
            res.peaks
        );
        assert!(res.peaks.first().unwrap().1.abs_diff(220) <= 2);
    }

    #[test]
    fn multiscale_config_recovers_narrow_hpge_peaks_and_close_doublets_in_mev() {
        let len = 1024_usize;
        // Calibrated in MeV (0..1.024 MeV, 0.001 MeV/ch) — breaks legacy hardcoded 25.0 & 5.0!
        let x_mev: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) * 0.001_f64).collect();
        let x_kev: Vec<f64> = (0..len).map(usize_to_f64).collect();
        let x_shifted: Vec<f64> = (0..len).map(|idx| usize_to_f64(idx) - 500.0_f64).collect();

        let mut counts = vec![1.0_f64; len];
        // Four isolated singlets + one close doublet 3 keV (3 ch -> 8 ch) apart
        for &(mu_ch, amp, sig_ch) in &[
            (80.0_f64, 500.0_f64, 1.4_f64),
            (250.0_f64, 700.0_f64, 1.5_f64),
            (500.0_f64, 600.0_f64, 1.7_f64),
            (507.5_f64, 450.0_f64, 1.7_f64),
            (820.0_f64, 550.0_f64, 2.0_f64),
        ] {
            for (idx, yi) in counts.iter_mut().enumerate() {
                let z_val = (usize_to_f64(idx) - mu_ch) / sig_ch;
                *yi = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *yi);
            }
        }
        for yi in &mut counts {
            *yi = yi.round();
        }

        let cfg = PeakFinderConfig::default();
        let res_mev = find_peaks_with_config(&counts, &x_mev, &cfg).unwrap();
        let res_kev = find_peaks_with_config(&counts, &x_kev, &cfg).unwrap();
        let res_shift = find_peaks_with_config(&counts, &x_shifted, &cfg).unwrap();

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
    fn multiscale_handles_nonlinear_quadratic_energy_calibration() {
        let len = 1024_usize;
        // Strongly non-linear quadratic calibration: dx grows from 1.4 to 3.85 keV/ch (~2.75x).
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| {
                let ch_f = usize_to_f64(idx);
                0.0012_f64.mul_add(ch_f * ch_f, 1.4_f64.mul_add(ch_f, 5.0_f64))
            })
            .collect();
        let peaks_e: &[(f64, f64)] = &[
            (220.0_f64, 950.0_f64),
            (662.0_f64, 1300.0_f64),
            (1332.0_f64, 850.0_f64),
            (2100.0_f64, 600.0_f64),
        ];
        let true_sig_e = |energy: f64| 0.35_f64.mul_add(energy, 16.0_f64).sqrt();

        let counts: Vec<f64> = x_axis
            .iter()
            .map(|&energy| {
                let bkg = 140.0_f64.mul_add((-energy / 1000.0_f64).exp(), 18.0_f64);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu_e, amp)| {
                        let sig_e = true_sig_e(mu_e);
                        amp * (-0.5_f64 * ((energy - mu_e) / sig_e).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        let res = find_peaks_with_config(&counts, &x_axis, &PeakFinderConfig::default()).unwrap();
        assert_eq!(
            res.peaks.len(),
            peaks_e.len(),
            "expected all 4 peaks on non-linear x axis, got {:?}",
            res.peaks
        );
        for (&(_, centre, _), &(mu_e, _)) in res.peaks.iter().zip(peaks_e.iter()) {
            let x_c = x_axis.get(centre).copied().unwrap();
            assert!(
                (x_c - mu_e).abs() <= 6.0_f64,
                "non-linear centroid mismatch: got {x_c:.1}, expected {mu_e:.1}"
            );
        }
        let model = res.resolution.expect("resolution should be calibrated");
        assert!(
            (model.predict_sigma_x(1332.0_f64) - true_sig_e(1332.0_f64)).abs() < 3.0_f64,
            "non-linear resolution prediction drifted: got {:.2}, true {:.2}",
            model.predict_sigma_x(1332.0_f64),
            true_sig_e(1332.0_f64)
        );
    }

    fn build_lld_valley_test_spectrum(len: usize) -> (Vec<f64>, Vec<f64>) {
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| usize_to_f64(idx).mul_add(2.8_f64, -13.0_f64))
            .collect();
        let mut counts = vec![0.0_f64; len];

        for (idx, (&energy, dst)) in x_axis.iter().zip(counts.iter_mut()).enumerate() {
            if idx < 10 {
                continue; // Hardware LLD cutoff below ch 10 (~15 keV)
            }
            // Steep LLD electronic turn-on spike at ch 12 (~20.6 keV) dropping into ch 16 valley (~32 keV)
            let lld_spike =
                1_650.0_f64 * (-0.5_f64 * ((usize_to_f64(idx) - 12.0_f64) / 1.3_f64).powi(2)).exp();
            // High Compton/skyshine continuum (~4800 -> 3200 cts) so right flank stays > 0.55 * apex,
            // plus a low-E dip near the ~32 keV housing/window absorption valley (~2100 cts)
            let window_att = (-0.58_f64).mul_add(
                (-((energy - 18.0_f64).max(0.0_f64) / 36.0_f64).powi(2)).exp(),
                1.0_f64,
            );
            let continuum = if idx >= 11 {
                (window_att * 4_900.0_f64).mul_add(
                    (-(energy - 15.0_f64).max(0.0_f64) / 380.0_f64).exp(),
                    25.0_f64,
                )
            } else {
                10.0_f64
            };
            // Composite low-energy K X-ray + backscatter peak (~75-95 keV) with broad right shoulder
            let xray_alpha =
                2_400.0_f64 * (-0.5_f64 * ((energy - 77.0_f64) / 15.0_f64).powi(2)).exp();
            let xray_beta =
                1_850.0_f64 * (-0.5_f64 * ((energy - 93.0_f64) / 21.0_f64).powi(2)).exp();
            let skyshine =
                1_350.0_f64 * (-0.5_f64 * ((energy - 124.0_f64) / 30.0_f64).powi(2)).exp();

            // Higher-energy monoenergetic calibration photopeaks
            let p239 = 550.0_f64 * (-0.5_f64 * ((energy - 239.0_f64) / 10.5_f64).powi(2)).exp();
            let p609 = 480.0_f64 * (-0.5_f64 * ((energy - 609.0_f64) / 20.0_f64).powi(2)).exp();
            let p1461 = 620.0_f64 * (-0.5_f64 * ((energy - 1461.0_f64) / 36.0_f64).powi(2)).exp();
            let p2615 = 340.0_f64 * (-0.5_f64 * ((energy - 2615.0_f64) / 52.0_f64).powi(2)).exp();

            let raw = continuum
                + lld_spike
                + xray_alpha
                + xray_beta
                + skyshine
                + p239
                + p609
                + p1461
                + p2615;
            let turn_on = if idx == 10 {
                0.01_f64
            } else if idx == 11 {
                0.35_f64
            } else {
                1.0_f64
            };
            *dst = (raw * turn_on).round();
        }
        (x_axis, counts)
    }

    #[test]
    fn multiscale_recovers_low_energy_peak_after_lld_valley_without_lld_false_positive() {
        let len = 1024_usize;
        let (x_axis, counts) = build_lld_valley_test_spectrum(len);

        let res = find_peaks_with_config(&counts, &x_axis, &PeakFinderConfig::default()).unwrap();
        let centres_kev: Vec<f64> = res
            .peaks
            .iter()
            .map(|&(_, centre, _)| x_axis.get(centre).copied().unwrap())
            .collect();

        // Must NOT trigger on the ~20 keV LLD spike (ch 11..14)
        assert!(
            res.peaks
                .iter()
                .all(|&(_, centre, _)| x_axis.get(centre).copied().unwrap() > 55.0_f64),
            "unexpected LLD spike false positive in {centres_kev:?}"
        );

        // Must recover a single clean ROI on the ~75-95 keV peak starting near the ~28-42 keV valley
        let low_rois: Vec<(usize, usize, usize)> = res
            .peaks
            .iter()
            .copied()
            .filter(|&(_, centre, _)| {
                (65.0_f64..=110.0_f64).contains(&x_axis.get(centre).copied().unwrap())
            })
            .collect();
        assert_eq!(
            low_rois.len(),
            1,
            "expected 1 clean ROI on ~75-95 keV peak after LLD valley, got {low_rois:?} (centres={centres_kev:?})"
        );
        let (l0, _, r0) = low_rois.first().copied().unwrap();
        let x_l0 = x_axis.get(l0).copied().unwrap();
        let x_r0 = x_axis.get(r0).copied().unwrap();
        assert!(
            (25.0_f64..=45.0_f64).contains(&x_l0),
            "expected low-E ROI left bound near ~32 keV valley, got {x_l0:.1} keV (ch {l0})"
        );
        assert!(
            (130.0_f64..=185.0_f64).contains(&x_r0),
            "expected low-E ROI right bound on right flank (~130-185 keV), got {x_r0:.1} keV (ch {r0})"
        );

        // Mismatched x/y slice lengths must return an explicit LengthMismatch error.
        let short_x = x_axis
            .get(..len.saturating_sub(1))
            .ok_or("short_x slice out of bounds")
            .unwrap();
        let mismatch = find_peaks_with_config(&counts, short_x, &PeakFinderConfig::default());
        assert_eq!(
            mismatch,
            Err(PeakFinderError::LengthMismatch {
                x_len: len.saturating_sub(1),
                y_len: len,
            })
        );
    }

    #[test]
    fn multiscale_recovers_peaks_across_truncated_and_extended_energy_ranges() {
        let cfg = PeakFinderConfig::default();

        // 1. Truncated 0..1024 keV spectrum (4 peaks inside 1 MeV span).
        let x_trunc: Vec<f64> = (0..1024_usize).map(usize_to_f64).collect();
        let peaks_trunc: &[(f64, f64, f64)] = &[
            (122.0_f64, 5.5_f64, 1100.0_f64),
            (344.0_f64, 8.0_f64, 950.0_f64),
            (662.0_f64, 10.5_f64, 1200.0_f64),
            (880.0_f64, 12.0_f64, 700.0_f64),
        ];
        let y_trunc: Vec<f64> = x_trunc
            .iter()
            .map(|&energy| {
                let bkg = 120.0_f64.mul_add((-energy / 450.0_f64).exp(), 20.0_f64);
                let sig: f64 = peaks_trunc
                    .iter()
                    .map(|&(mu_e, sig_e, amp)| {
                        amp * (-0.5_f64 * ((energy - mu_e) / sig_e).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();
        let res_trunc = find_peaks_with_config(&y_trunc, &x_trunc, &cfg).unwrap();
        assert_eq!(res_trunc.peaks.len(), peaks_trunc.len());

        // 2. Extended 0..6144 keV spectrum (same low-E peaks occupy only the bottom ~15% of span).
        let x_ext: Vec<f64> = (0..1024_usize)
            .map(|idx| usize_to_f64(idx) * 6.0_f64)
            .collect();
        let peaks_ext: &[(f64, f64, f64)] = &[
            (344.0_f64, 18.0_f64, 1100.0_f64),
            (662.0_f64, 24.0_f64, 1200.0_f64),
            (1461.0_f64, 34.0_f64, 900.0_f64),
            (4438.0_f64, 55.0_f64, 750.0_f64),
        ];
        let y_ext: Vec<f64> = x_ext
            .iter()
            .map(|&energy| {
                let bkg = 120.0_f64.mul_add((-energy / 1800.0_f64).exp(), 15.0_f64);
                let sig: f64 = peaks_ext
                    .iter()
                    .map(|&(mu_e, sig_e, amp)| {
                        amp * (-0.5_f64 * ((energy - mu_e) / sig_e).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();
        let res_ext = find_peaks_with_config(&y_ext, &x_ext, &cfg).unwrap();
        assert_eq!(res_ext.peaks.len(), peaks_ext.len());
    }

    #[test]
    fn multiscale_recovers_same_peaks_under_2x_rebinning() {
        let n_fine = 1024_usize;
        let x_fine: Vec<f64> = (0..n_fine).map(|idx| usize_to_f64(idx) * 2.5_f64).collect();
        let peaks_e: &[(f64, f64, f64)] = &[
            (300.0_f64, 12.0_f64, 900.0_f64),
            (662.0_f64, 18.0_f64, 1400.0_f64),
            (1173.0_f64, 24.0_f64, 800.0_f64),
            (1461.0_f64, 27.0_f64, 650.0_f64),
        ];
        let y_fine: Vec<f64> = x_fine
            .iter()
            .map(|&energy| {
                let bkg = 180.0_f64.mul_add((-energy / 900.0_f64).exp(), 20.0_f64);
                let sig: f64 = peaks_e
                    .iter()
                    .map(|&(mu_e, sig_e, amp)| {
                        amp * (-0.5_f64 * ((energy - mu_e) / sig_e).powi(2)).exp()
                    })
                    .sum();
                (bkg + sig).round()
            })
            .collect();

        // 2x rebinning: sum adjacent count pairs and average adjacent bin centres.
        let x_coarse: Vec<f64> = x_fine
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[first, second]| f64::midpoint(first, second))
            .collect();
        let y_coarse: Vec<f64> = y_fine
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[first, second]| first + second)
            .collect();

        let cfg = PeakFinderConfig::default();
        let res_fine = find_peaks_with_config(&y_fine, &x_fine, &cfg).unwrap();
        let res_coarse = find_peaks_with_config(&y_coarse, &x_coarse, &cfg).unwrap();

        assert_eq!(res_fine.peaks.len(), peaks_e.len());
        assert_eq!(res_coarse.peaks.len(), peaks_e.len());

        for (&(_, cf, _), &(_, cc, _)) in res_fine.peaks.iter().zip(res_coarse.peaks.iter()) {
            let x_f = x_fine.get(cf).copied().unwrap();
            let x_c = x_coarse.get(cc).copied().unwrap();
            assert!(
                (x_f - x_c).abs() <= 6.0_f64,
                "2x rebinned centroid drifted: fine={x_f:.1} vs coarse={x_c:.1}"
            );
        }

        // 4x rebinning (256 channels): verify scale-invariant heuristics keep recovering all peaks.
        let x_q: Vec<f64> = x_fine
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[x0, x1, x2, x3]| 0.25_f64 * (x0 + x1 + x2 + x3))
            .collect();
        let y_q: Vec<f64> = y_fine
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[y0, y1, y2, y3]| y0 + y1 + y2 + y3)
            .collect();
        let res_q = find_peaks_with_config(&y_q, &x_q, &cfg).unwrap();
        assert_eq!(res_q.peaks.len(), peaks_e.len());
        for (&(_, cf, _), &(_, cq, _)) in res_fine.peaks.iter().zip(res_q.peaks.iter()) {
            let x_f = x_fine.get(cf).copied().unwrap();
            let x_quad = x_q.get(cq).copied().unwrap();
            assert!(
                (x_f - x_quad).abs() <= 12.0_f64,
                "4x rebinned centroid drifted: fine={x_f:.1} vs 4x={x_quad:.1}"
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
        assert!(res_model.n_eff() > 1.0_f64);
        assert!(
            (res_model.predict_sigma_x(662.0_f64) - 18.0_f64).abs() < 2.0_f64,
            "expected sigma_x(662) ≈ 18.0, got {:.2}",
            res_model.predict_sigma_x(662.0_f64)
        );
    }

    #[test]
    fn real_eu152_spectrum_detects_major_peaks_without_overlapping_duplicates() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/103-GRF-Eu152.xml"
        ))
        .unwrap();
        let counts: Vec<f64> = xml
            .lines()
            .filter_map(|line| {
                let inner = line
                    .trim()
                    .strip_prefix("<DataPoint>")?
                    .strip_suffix("</DataPoint>")?;
                inner.parse::<f64>().ok()
            })
            .collect();
        let x_axis: Vec<f64> = (0..counts.len())
            .map(|idx| {
                let ch_f = usize_to_f64(idx);
                3.704_700_2e-4_f64
                    .mul_add(ch_f * ch_f, 2.369_497_5_f64.mul_add(ch_f, 4.258_309_f64))
            })
            .collect();

        for win_len in [11_usize, 15_usize, 21_usize] {
            let res = find_peaks(&counts, &x_axis, win_len).unwrap();
            let centres_kev: Vec<f64> = res
                .peaks
                .iter()
                .map(|&(_, centre, _)| x_axis.get(centre).copied().unwrap())
                .collect();
            for expected in [42.0_f64, 125.0_f64, 247.0_f64, 345.0_f64] {
                assert!(
                    centres_kev
                        .iter()
                        .any(|&energy| (energy - expected).abs() < 12.0_f64),
                    "window {win_len}: expected peak near {expected} keV, got {centres_kev:?}"
                );
            }
            for (idx, &(l1, _, r1)) in res.peaks.iter().enumerate() {
                for &(l2, _, r2) in res.peaks.iter().skip(idx.saturating_add(1)) {
                    let inter = r1.min(r2).saturating_sub(l1.max(l2));
                    let min_w = r1.saturating_sub(l1).min(r2.saturating_sub(l2)).max(1);
                    assert!(
                        (usize_to_f64(inter) / usize_to_f64(min_w)) < 0.8_f64,
                        "window {win_len}: duplicate overlapping ROIs ({l1}, _, {r1}) and ({l2}, _, {r2})"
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
            .filter_map(|line| line.trim().parse::<f64>().ok())
            .collect();
        let x_hpge: Vec<f64> = (0..y_hpge.len()).map(usize_to_f64).collect();
        let res = find_peaks(&y_hpge, &x_hpge, 7).unwrap();
        assert!(
            res.peaks.len() >= 15,
            "expected >= 15 sharp Eu-152 peaks on HPGe (wl=7), got {} ({})",
            res.peaks.len(),
            res.log_info
        );
    }

    #[test]
    fn rejects_duplicate_x_and_negative_variance_while_allowing_zero_variance() {
        let x_axis: Vec<f64> = (0..64_usize).map(usize_to_f64).collect();
        let mut x_dup = x_axis.clone();
        let v14 = x_dup.get(14).copied().expect("x_dup missing index 14");
        if let Some(slot) = x_dup.get_mut(15) {
            *slot = v14;
        }
        let counts = vec![10.0_f64; 64];
        let cfg = PeakFinderConfig::default();
        assert_eq!(
            find_peaks_with_config(&counts, &x_dup, &cfg),
            Err(PeakFinderError::NonMonotonicX)
        );

        let mut neg_var = vec![4.0_f64; 64];
        if let Some(slot) = neg_var.get_mut(7) {
            *slot = -0.1_f64;
        }
        assert_eq!(
            find_peaks_with_config(
                &counts,
                &x_axis,
                &PeakFinderConfig {
                    variance: Some(&neg_var),
                    ..cfg
                },
            ),
            Err(PeakFinderError::NegativeVariance)
        );

        // Zero variance in zero-count background-subtracted channels remains valid.
        let zero_var = vec![0.0_f64; 64];
        let zeros = vec![0.0_f64; 64];
        let res = find_peaks_with_config(
            &zeros,
            &x_axis,
            &PeakFinderConfig {
                variance: Some(&zero_var),
                ..cfg
            },
        )
        .unwrap();
        assert_eq!(res.peaks, Vec::new());
    }

    #[test]
    fn sub_sparrow_blend_splits_when_enabled_and_preserves_singlet() {
        let len = 800_usize;
        let x_axis: Vec<f64> = (0..len)
            .map(|idx| usize_to_f64(idx).mul_add(2.5_f64, 10.0_f64))
            .collect();
        // Resolution law: sigma_E(E) = 2.5 + 0.52 * sqrt(E) -> ~19.7 keV at 1100 keV
        // so Eu-152 1085.8 + 1112.1 keV has sub-Sparrow separation 1.33 * sigma (< 2.0 * sigma).
        let sig_e = |energy: f64| 0.52_f64.mul_add(energy.sqrt(), 2.5_f64);

        let mut counts = vec![30.0_f64; len];
        // Singlet anchors at 120, 350, 780, 1410 keV
        for &(e0, amp) in &[
            (120.0_f64, 2500.0_f64),
            (350.0_f64, 1800.0_f64),
            (780.0_f64, 600.0_f64),
            (1410.0_f64, 500.0_f64),
        ] {
            let sig_val = sig_e(e0);
            for (&xi, yi) in x_axis.iter().zip(counts.iter_mut()) {
                let z_val = (xi - e0) / sig_val;
                *yi = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *yi);
            }
        }
        // Unresolved sub-Sparrow Eu-152 doublet: 1086 + 1112 keV (sep = 26 keV ~ 1.33 * sigma)
        for &(e0, amp) in &[(1085.8_f64, 420.0_f64), (1112.1_f64, 520.0_f64)] {
            let sig_val = sig_e(e0);
            for (&xi, yi) in x_axis.iter().zip(counts.iter_mut()) {
                let z_val = (xi - e0) / sig_val;
                *yi = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *yi);
            }
        }
        for yi in &mut counts {
            *yi = yi.round();
        }

        let res_split =
            find_peaks_with_config(&counts, &x_axis, &PeakFinderConfig::default()).unwrap();
        let res_nosplit = find_peaks_with_config(
            &counts,
            &x_axis,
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
        for &(left, centre, right) in &res_split.peaks {
            assert!(left < centre && centre < right);
        }
        for (idx, &(l1, _, r1)) in res_split.peaks.iter().enumerate() {
            for &(l2, _, r2) in res_split.peaks.iter().skip(idx.saturating_add(1)) {
                let inter = r1.min(r2).saturating_sub(l1.max(l2));
                let min_w = r1.saturating_sub(l1).min(r2.saturating_sub(l2)).max(1);
                assert!((usize_to_f64(inter) / usize_to_f64(min_w)) <= 0.5_f64);
            }
        }
    }
}
