//! Differential count-rate (`counts/s`) estimator for cumulative-spectrum detectors.
//!
//! Used by instruments such as `digiBase`, `digiDART`, and Detective X that expose
//! cumulative channel counts and live time rather than an instantaneous CPS register.

/// Computes differential count rate (`counts/s`) from consecutive cumulative
/// spectrum count totals and live-time counters (in seconds).
///
/// # Examples
///
/// ```
/// use luracs_clients::driver::CpsEstimator;
///
/// let mut est = CpsEstimator::new();
/// assert_eq!(est.update(100.0, 10.0), None);
/// assert_eq!(est.update(150.0, 11.0), Some(50.0));
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct CpsEstimator {
    last_livetime_secs: Option<f64>,
    last_total_counts: Option<f64>,
}

impl CpsEstimator {
    /// Creates a new estimator with no recorded baseline.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_livetime_secs: None,
            last_total_counts: None,
        }
    }

    /// Clears the stored baseline (for example when acquisition restarts or the spectrum resets).
    pub const fn reset(&mut self) {
        self.last_total_counts = None;
        self.last_livetime_secs = None;
    }

    /// Records the latest cumulative counts and live time (`s`) and returns the differential CPS.
    ///
    /// Returns `None` on non-finite inputs, on the first sample (which establishes the
    /// baseline), on external counter resets (`delta_live < 0.0 || delta_counts < 0.0`,
    /// which re-anchor the baseline), or when `delta_live < 1e-3 s` (leaving the previous
    /// baseline intact).
    pub fn update(&mut self, total_counts: f64, livetime_secs: f64) -> Option<f64> {
        if !total_counts.is_finite()
            || !livetime_secs.is_finite()
            || total_counts < 0.0_f64
            || livetime_secs < 0.0_f64
        {
            return None;
        }

        let (Some(prev_counts), Some(prev_live)) =
            (self.last_total_counts, self.last_livetime_secs)
        else {
            self.last_total_counts = Some(total_counts);
            self.last_livetime_secs = Some(livetime_secs);
            return None;
        };

        let delta_live = livetime_secs - prev_live;
        let delta_counts = total_counts - prev_counts;
        if !delta_live.is_finite() || !delta_counts.is_finite() {
            return None;
        }
        if delta_live < 0.0_f64 || delta_counts < 0.0_f64 {
            // Hardware counters reset externally without calling `reset()`:
            // re-anchor baseline so the very next observation produces a valid CPS.
            self.last_total_counts = Some(total_counts);
            self.last_livetime_secs = Some(livetime_secs);
            return None;
        }
        if delta_live < 1e-3_f64 {
            // Sub-millisecond or non-advancing livetime (paused, duplicate, or jitter):
            // do not advance baseline so subsequent valid samples use the last good baseline.
            return None;
        }

        let cps = delta_counts / delta_live;
        if !cps.is_finite() {
            return None;
        }

        self.last_total_counts = Some(total_counts);
        self.last_livetime_secs = Some(livetime_secs);

        Some(cps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cps_estimator_ignores_nan_and_inf_without_poisoning_baseline() {
        let mut est = CpsEstimator::new();

        // Non-finite inputs before any baseline must not poison initial state.
        assert_eq!(est.update(f64::NAN, 1.0), None);
        assert_eq!(est.update(100.0, f64::NAN), None);
        assert_eq!(est.update(f64::INFINITY, 1.0), None);
        assert_eq!(est.update(100.0, f64::NEG_INFINITY), None);
        assert_eq!(est.update(-1.0, 1.0), None);
        assert_eq!(est.update(10.0, -1.0), None);

        // Establish valid baseline.
        assert_eq!(est.update(100.0, 10.0), None);

        // Non-finite updates after baseline must be ignored without poisoning baseline.
        assert_eq!(est.update(f64::NAN, 11.0), None);
        assert_eq!(est.update(150.0, f64::INFINITY), None);
        assert_eq!(est.update(f64::NEG_INFINITY, 11.0), None);
        assert_eq!(est.update(150.0, f64::NAN), None);

        // Sub-1e-3s livetime progression must be rejected without advancing baseline.
        assert_eq!(est.update(120.0, 10.0005), None);
        assert_eq!(est.update(125.0, 10.0009), None);

        // Subsequent valid sample computes against the original (100.0, 10.0) baseline.
        let cps = est
            .update(150.0, 11.0)
            .expect("valid sample after ignored inputs");
        assert!(
            (cps - 50.0).abs() < 1e-6_f64,
            "expected 50.0 CPS, got {cps}"
        );
    }

    #[test]
    fn cps_estimator_external_counter_reset_reanchors() {
        let mut est = CpsEstimator::new();
        assert_eq!(est.update(1000.0, 20.0), None);
        let cps = est.update(1100.0, 22.0).unwrap();
        assert!((cps - 50.0).abs() < 1e-6_f64);

        // Hardware resets both counters externally (delta_live < 0 && delta_counts < 0).
        assert_eq!(est.update(40.0, 1.0), None);
        // Very next reading computes CPS cleanly against the re-anchored (40.0, 1.0) baseline.
        let cps_after_reset = est.update(100.0, 2.5).expect("valid CPS after re-anchor");
        assert!((cps_after_reset - 40.0).abs() < 1e-6_f64);

        // Counts drop while livetime advances (delta_counts < 0) also re-anchors cleanly.
        assert_eq!(est.update(10.0, 3.5), None);
        let cps_after_count_drop = est.update(60.0, 4.5).expect("valid CPS after count drop");
        assert!((cps_after_count_drop - 50.0).abs() < 1e-6_f64);
    }

    #[test]
    fn cps_estimator_first_sample_is_none() {
        let mut est = CpsEstimator::new();
        assert_eq!(est.update(100.0, 10.0), None);
    }

    #[test]
    fn cps_estimator_normal_progression() {
        let mut est = CpsEstimator::new();
        assert_eq!(est.update(100.0, 10.0), None);

        // 1 second later, 50 new counts -> 50 CPS
        let cps = est.update(150.0, 11.0).unwrap();
        assert!((cps - 50.0).abs() < 1e-6_f64);

        // 2 seconds later, 200 new counts -> 100 CPS
        let cps2 = est.update(350.0, 13.0).unwrap();
        assert!((cps2 - 100.0).abs() < 1e-6_f64);
    }

    #[test]
    fn cps_estimator_reset() {
        let mut est = CpsEstimator::new();
        est.update(100.0, 10.0);
        assert!(est.update(150.0, 11.0).is_some());

        est.reset();
        // After reset, first sample is baseline again
        assert_eq!(est.update(200.0, 12.0), None);
        assert!(est.update(250.0, 13.0).is_some());
    }

    #[test]
    fn cps_estimator_zero_dt_returns_none() {
        let mut est = CpsEstimator::new();
        est.update(100.0, 10.0);
        assert_eq!(est.update(100.0, 10.0), None);
    }
}
