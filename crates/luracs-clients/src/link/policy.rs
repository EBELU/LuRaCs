//! Composable reconnection policies combining backoff strategies and termination limits.

use std::time::Duration;

/// Progression of delays between consecutive reconnection attempts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackoffStrategy {
    /// Fixed delay between every retry attempt.
    Constant(Duration),
    /// Exponentially increasing delay `min(initial * multiplier^attempt, max)`.
    Exponential {
        /// Delay before the first retry (`attempt == 0`).
        initial: Duration,
        /// Multiplicative growth factor per attempt.
        multiplier: f64,
        /// Upper bound on the computed delay.
        max: Duration,
    },
    /// Linearly increasing delay `min(initial + step * attempt, max)`.
    Linear {
        /// Delay before the first retry (`attempt == 0`).
        initial: Duration,
        /// Increment added per subsequent retry.
        step: Duration,
        /// Upper bound on the computed delay.
        max: Duration,
    },
}

/// Composable termination limits for reconnection loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectLimit {
    /// Discontinues reconnection after `N` failed attempts.
    MaxAttempts(u32),
    /// Discontinues reconnection once total elapsed time reaches `Duration`.
    MaxElapsed(Duration),
}

/// Composable reconnection policy combining a [`BackoffStrategy`] with zero or more [`ReconnectLimit`]s.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use luracs_clients::link::ReconnectPolicy;
///
/// let policy = ReconnectPolicy::exponential(
///     Duration::from_millis(100),
///     2.0,
///     Duration::from_millis(500),
/// )
/// .with_max_attempts(3);
///
/// assert_eq!(policy.next_attempt(0, Duration::ZERO), Some(Duration::from_millis(100)));
/// assert_eq!(policy.next_attempt(1, Duration::from_millis(100)), Some(Duration::from_millis(200)));
/// assert_eq!(policy.next_attempt(3, Duration::from_millis(700)), None);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ReconnectPolicy {
    enabled: bool,
    /// Termination conditions checked before each attempt.
    pub limits: Vec<ReconnectLimit>,
    /// Delay schedule used between retry attempts.
    pub strategy: BackoffStrategy,
}

impl BackoffStrategy {
    /// Calculates the backoff delay for a zero-based attempt index.
    #[must_use]
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        match self {
            Self::Constant(delay) => *delay,
            Self::Linear { initial, step, max } => {
                let added = step.saturating_mul(attempt);
                initial.saturating_add(added).min(*max)
            }
            Self::Exponential {
                initial,
                multiplier,
                max,
            } => {
                // INVARIANT: Guard non-finite or non-positive `multiplier` BEFORE `powf`
                // because IEEE-754 defines `NaN.powf(0.0) == 1.0` and `(-x).powf(0.0) == 1.0`.
                if !multiplier.is_finite() || *multiplier <= 0.0 {
                    return Duration::ZERO;
                }
                let factor = multiplier.powf(f64::from(attempt));
                let secs = initial.as_secs_f64() * factor;
                // INVARIANT: Guard NaN, negative, and infinite values before `Duration::from_secs_f64`,
                // which panics on non-finite or negative inputs (e.g. huge `attempt` counts).
                if secs.is_nan() || secs < 0.0 {
                    return Duration::ZERO;
                }
                Duration::try_from_secs_f64(secs).map_or(*max, |delay| delay.min(*max))
            }
        }
    }
}

impl ReconnectLimit {
    /// Returns `true` if this limit has been reached or exceeded.
    #[must_use]
    pub const fn is_exceeded(&self, attempt: u32, elapsed: Duration) -> bool {
        match self {
            Self::MaxAttempts(max) => attempt >= *max,
            Self::MaxElapsed(max) => elapsed.as_nanos() >= max.as_nanos(),
        }
    }
}

impl ReconnectPolicy {
    /// Returns the default policy for BLE detectors (`500 ms` initial, `1.5x` backoff, `10 s` cap, 10 attempts / 2 min).
    #[must_use]
    pub fn ble_default() -> Self {
        Self::exponential(Duration::from_millis(500), 1.5, Duration::from_secs(10))
            .with_max_attempts(10)
            .with_max_elapsed(Duration::from_secs(120))
    }

    /// Builds a constant-delay reconnection policy.
    #[must_use]
    pub const fn constant(delay: Duration) -> Self {
        Self {
            strategy: BackoffStrategy::Constant(delay),
            limits: Vec::new(),
            enabled: true,
        }
    }

    /// Builds an exponential-backoff reconnection policy.
    #[must_use]
    pub const fn exponential(initial: Duration, multiplier: f64, max: Duration) -> Self {
        Self {
            strategy: BackoffStrategy::Exponential {
                initial,
                multiplier,
                max,
            },
            limits: Vec::new(),
            enabled: true,
        }
    }

    /// Returns `true` if this policy permits at least one reconnection attempt.
    #[must_use]
    pub fn is_reconnectable(&self) -> bool {
        if !self.enabled {
            return false;
        }
        for limit in &self.limits {
            match limit {
                ReconnectLimit::MaxAttempts(0) => return false,
                ReconnectLimit::MaxElapsed(max) if max.is_zero() => return false,
                ReconnectLimit::MaxAttempts(_) | ReconnectLimit::MaxElapsed(_) => {}
            }
        }
        true
    }

    /// Builds a linear-backoff reconnection policy.
    #[must_use]
    pub const fn linear(initial: Duration, step: Duration, max: Duration) -> Self {
        Self {
            strategy: BackoffStrategy::Linear { initial, step, max },
            limits: Vec::new(),
            enabled: true,
        }
    }

    /// Returns the default policy for network detectors (`500 ms` initial, `2.0x` backoff, `10 s` cap, 10 attempts / 2 min).
    #[must_use]
    pub fn network_default() -> Self {
        Self::exponential(Duration::from_millis(500), 2.0, Duration::from_secs(10))
            .with_max_attempts(10)
            .with_max_elapsed(Duration::from_secs(120))
    }

    /// Returns a fail-fast non-reconnecting policy (used for USB links).
    #[must_use]
    pub const fn never() -> Self {
        Self {
            strategy: BackoffStrategy::Constant(Duration::ZERO),
            limits: Vec::new(),
            enabled: false,
        }
    }

    /// Evaluates the policy for the given zero-based `attempt` count and total `elapsed` time.
    ///
    /// Returns `Some(delay)` to wait before the next attempt, or `None` once any
    /// configured [`ReconnectLimit`] has been reached.
    #[must_use]
    pub fn next_attempt(&self, attempt: u32, elapsed: Duration) -> Option<Duration> {
        if !self.is_reconnectable() {
            return None;
        }

        for limit in &self.limits {
            if limit.is_exceeded(attempt, elapsed) {
                return None;
            }
        }

        Some(self.strategy.delay_for_attempt(attempt))
    }

    /// Appends a custom [`ReconnectLimit`] to this policy.
    #[must_use]
    pub fn with_limit(mut self, limit: ReconnectLimit) -> Self {
        self.limits.push(limit);
        self
    }

    /// Appends a [`ReconnectLimit::MaxAttempts`] limit to this policy.
    #[must_use]
    pub fn with_max_attempts(self, attempts: u32) -> Self {
        self.with_limit(ReconnectLimit::MaxAttempts(attempts))
    }

    /// Appends a [`ReconnectLimit::MaxElapsed`] limit to this policy.
    #[must_use]
    pub fn with_max_elapsed(self, max: Duration) -> Self {
        self.with_limit(ReconnectLimit::MaxElapsed(max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_exponential_and_linear_never_panic_on_huge_attempt() {
        let exp = BackoffStrategy::Exponential {
            initial: Duration::from_millis(500),
            multiplier: 2.0_f64,
            max: Duration::from_secs(10),
        };
        assert_eq!(exp.delay_for_attempt(1000), Duration::from_secs(10));
        assert_eq!(exp.delay_for_attempt(u32::MAX), Duration::from_secs(10));

        let exp_zero = BackoffStrategy::Exponential {
            initial: Duration::ZERO,
            multiplier: 2.0_f64,
            max: Duration::from_secs(10),
        };
        assert_eq!(exp_zero.delay_for_attempt(2000), Duration::ZERO);

        let exp_nan = BackoffStrategy::Exponential {
            initial: Duration::from_millis(100),
            multiplier: f64::NAN,
            max: Duration::from_secs(5),
        };
        assert_eq!(exp_nan.delay_for_attempt(0), Duration::ZERO);
        assert_eq!(exp_nan.delay_for_attempt(1), Duration::ZERO);

        let exp_neg = BackoffStrategy::Exponential {
            initial: Duration::from_millis(100),
            multiplier: -2.0_f64,
            max: Duration::from_secs(5),
        };
        assert_eq!(exp_neg.delay_for_attempt(0), Duration::ZERO);
        assert_eq!(exp_neg.delay_for_attempt(2), Duration::ZERO);

        let lin = BackoffStrategy::Linear {
            initial: Duration::MAX.checked_sub(Duration::from_secs(1)).unwrap(),
            step: Duration::from_secs(10),
            max: Duration::MAX,
        };
        assert_eq!(lin.delay_for_attempt(1), Duration::MAX);
        assert_eq!(lin.delay_for_attempt(1000), Duration::MAX);
    }

    #[test]
    fn reconnect_policy_sub_ms_and_constant_zero_not_misidentified_as_never() {
        let zero_const = ReconnectPolicy::constant(Duration::ZERO);
        assert!(zero_const.is_reconnectable());
        assert_eq!(
            zero_const.next_attempt(0, Duration::ZERO),
            Some(Duration::ZERO)
        );

        let never = ReconnectPolicy::never();
        assert!(!never.is_reconnectable());
        assert_eq!(never.next_attempt(0, Duration::ZERO), None);

        // Sub-millisecond MaxElapsed must not truncate to 0ms.
        let sub_ms = ReconnectPolicy::constant(Duration::from_millis(1))
            .with_max_elapsed(Duration::from_micros(500));
        assert!(sub_ms.is_reconnectable());
        assert_eq!(
            sub_ms.next_attempt(0, Duration::from_micros(100)),
            Some(Duration::from_millis(1))
        );
        assert_eq!(sub_ms.next_attempt(0, Duration::from_micros(500)), None);

        // MaxElapsed(ZERO) is not reconnectable.
        let zero_elapsed =
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_elapsed(Duration::ZERO);
        assert!(!zero_elapsed.is_reconnectable());
        assert_eq!(zero_elapsed.next_attempt(0, Duration::ZERO), None);
    }

    #[test]
    fn exponential_backoff() {
        let policy = ReconnectPolicy::exponential(
            Duration::from_millis(100),
            2.0,
            Duration::from_millis(500),
        )
        .with_max_attempts(4);

        assert!(policy.is_reconnectable());
        // Attempt 0: 100ms
        assert_eq!(
            policy.next_attempt(0, Duration::ZERO),
            Some(Duration::from_millis(100))
        );
        // Attempt 1: 200ms
        assert_eq!(
            policy.next_attempt(1, Duration::from_millis(100)),
            Some(Duration::from_millis(200))
        );
        // Attempt 2: 400ms
        assert_eq!(
            policy.next_attempt(2, Duration::from_millis(300)),
            Some(Duration::from_millis(400))
        );
        // Attempt 3: 800ms -> capped at 500ms
        assert_eq!(
            policy.next_attempt(3, Duration::from_millis(700)),
            Some(Duration::from_millis(500))
        );
        // Attempt 4: MaxAttempts(4) exceeded!
        assert_eq!(policy.next_attempt(4, Duration::from_millis(1200)), None);
    }

    #[test]
    fn linear_backoff() {
        let policy = ReconnectPolicy::linear(
            Duration::from_millis(100),
            Duration::from_millis(50),
            Duration::from_millis(200),
        );

        assert_eq!(
            policy.next_attempt(0, Duration::ZERO),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            policy.next_attempt(1, Duration::ZERO),
            Some(Duration::from_millis(150))
        );
        assert_eq!(
            policy.next_attempt(2, Duration::ZERO),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            policy.next_attempt(3, Duration::ZERO),
            Some(Duration::from_millis(200))
        );
    }

    #[test]
    fn max_elapsed_limit() {
        let policy = ReconnectPolicy::constant(Duration::from_millis(50))
            .with_max_elapsed(Duration::from_secs(1));

        assert_eq!(
            policy.next_attempt(0, Duration::from_millis(500)),
            Some(Duration::from_millis(50))
        );
        assert_eq!(
            policy.next_attempt(1, Duration::from_millis(999)),
            Some(Duration::from_millis(50))
        );
        // Exceeded elapsed 1s
        assert_eq!(policy.next_attempt(2, Duration::from_millis(1001)), None);
    }

    #[test]
    fn never_policy() {
        let policy = ReconnectPolicy::never();
        assert!(!policy.is_reconnectable());
        assert_eq!(policy.next_attempt(0, Duration::ZERO), None);
    }
}
