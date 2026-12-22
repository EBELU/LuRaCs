//! Shared utility helpers reused across multiple detector protocol drivers.

use std::sync::atomic::{AtomicBool, Ordering};

/// RAII guard that sets an `hv_ramping` flag to `true` on construction and clears it on drop.
#[derive(Debug)]
pub struct HvRampingGuard<'flag>(&'flag AtomicBool);

impl<'flag> HvRampingGuard<'flag> {
    /// Sets `flag` to `true` and returns a guard that clears it on drop.
    #[must_use]
    pub fn new(flag: &'flag AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}

impl Drop for HvRampingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Computes dead-time percentage `(real_secs - live_secs) / real_secs * 100.0`, clamped to `[0.0, 100.0]`.
///
/// Returns `f64::NAN` for non-finite inputs or when `real_secs <= 0.0`.
///
/// # Examples
///
/// ```
/// use luracs_clients::driver::compute_dead_time_pct;
///
/// assert!((compute_dead_time_pct(8.0, 10.0) - 20.0).abs() < 1e-9);
/// assert!(compute_dead_time_pct(1.0, 0.0).is_nan());
/// ```
#[must_use]
pub fn compute_dead_time_pct(live_secs: f64, real_secs: f64) -> f64 {
    if real_secs > 0.0 && real_secs.is_finite() && live_secs.is_finite() {
        ((real_secs - live_secs) / real_secs * 100.0).clamp(0.0, 100.0)
    } else {
        f64::NAN
    }
}

/// Converts a non-negative dose-equivalent rate (`Sv/h` or `rem/h` unit families) to `µSv/h`.
///
/// Tolerates UTF-8/Latin-1 mojibake (`"ÂµSv/h"`), case variations, and ASCII `'u'`, Greek `'μ'`,
/// or micro `'µ'` prefixes. Returns `None` if `value` is negative/non-finite, `unit` is not a
/// recognized dose-equivalent rate unit (e.g. exposure `R/h` or count rate `cps`), or the scaled
/// result overflows to infinity.
///
/// # Examples
///
/// ```
/// use luracs_clients::driver::scale_dose_rate_to_micro_sv_per_hour;
///
/// assert_eq!(scale_dose_rate_to_micro_sv_per_hour(150.0, "nSv/h"), Some(0.15));
/// assert_eq!(scale_dose_rate_to_micro_sv_per_hour(2.5, "uSv/h"), Some(2.5));
/// assert_eq!(scale_dose_rate_to_micro_sv_per_hour(1.0, "cps"), None);
/// ```
#[must_use]
pub fn scale_dose_rate_to_micro_sv_per_hour(value: f64, unit: &str) -> Option<f64> {
    if !value.is_finite() || value < 0.0_f64 {
        return None;
    }
    let normalized = unit
        .trim()
        .replace('Â', "")
        .replace(['µ', 'μ'], "u")
        .to_ascii_lowercase();
    let factor = match normalized.as_str() {
        "nsv/h" => 1e-3_f64,
        "usv/h" => 1.0_f64,
        "msv/h" => 1e3_f64,
        "csv/h" | "rem/h" => 1e4_f64,
        "sv/h" => 1e6_f64,
        "urem/h" => 1e-2_f64,
        "mrem/h" => 10.0_f64,
        _ => return None,
    };
    let scaled = value * factor;
    scaled.is_finite().then_some(scaled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_dead_time_pct_clamps_and_handles_invalid_inputs() {
        assert!((compute_dead_time_pct(8.0, 10.0) - 20.0).abs() < 1e-9_f64);
        assert!((compute_dead_time_pct(12.0, 10.0) - 0.0).abs() < 1e-9_f64);
        assert!((compute_dead_time_pct(-5.0, 10.0) - 100.0).abs() < 1e-9_f64);
        assert!(compute_dead_time_pct(1.0, 0.0).is_nan());
        assert!(compute_dead_time_pct(f64::NAN, 10.0).is_nan());
        assert!(compute_dead_time_pct(1.0, f64::INFINITY).is_nan());
    }

    #[test]
    fn hv_ramping_guard_sets_and_clears_flag() {
        let flag = AtomicBool::new(false);
        {
            let _guard = HvRampingGuard::new(&flag);
            assert!(flag.load(Ordering::Acquire));
        }
        assert!(!flag.load(Ordering::Acquire));
    }

    #[test]
    fn scale_dose_rate_handles_si_prefixes_mojibake_and_invalid() {
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(150.0, "nSv/h").unwrap() - 0.15).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.5, "µSv/h").unwrap() - 2.5).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.5, "ÂµSv/h").unwrap() - 2.5).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.5, "μSv/h").unwrap() - 2.5).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.5, "uSv/h").unwrap() - 2.5).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(1.2, "mSv/h").unwrap() - 1200.0).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(0.001, "Sv/h").unwrap() - 1000.0).abs()
                < 1e-9_f64
        );
        assert!(scale_dose_rate_to_micro_sv_per_hour(1.0, "cps").is_none());
        assert!(scale_dose_rate_to_micro_sv_per_hour(f64::NAN, "uSv/h").is_none());
        assert!(scale_dose_rate_to_micro_sv_per_hour(f64::MAX, "Sv/h").is_none());
        assert!(scale_dose_rate_to_micro_sv_per_hour(-0.5, "uSv/h").is_none());
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.5, "USV/H").unwrap() - 2.5).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(1.5, "rem/h").unwrap() - 15_000.0).abs()
                < 1e-6_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(12.0, "µrem/h").unwrap() - 0.12).abs() < 1e-9_f64
        );
        assert!(
            (scale_dose_rate_to_micro_sv_per_hour(2.0, "mrem/h").unwrap() - 20.0).abs() < 1e-9_f64
        );
        assert!(scale_dose_rate_to_micro_sv_per_hour(1.0, "R/h").is_none());
    }
}
