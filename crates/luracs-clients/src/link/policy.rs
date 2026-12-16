//! Composable reconnection policies for transport links (BLE and TCP).
//!
//! Combines a [`BackoffStrategy`] (constant, linear, or exponential retry
//! delays) with zero or more [`ReconnectLimit`] termination boundaries.

use std::time::Duration;

/// Progression of delays between consecutive reconnection attempts.
#[derive(Debug, Clone, PartialEq)]
pub enum BackoffStrategy {
    /// Fixed delay between every retry attempt.
    Constant(Duration),
    /// Delay starting at `initial` and increasing by `step` per attempt, capped
    /// at `max`.
    Linear {
        /// Delay before attempt `0`.
        initial: Duration,
        /// Linear increment added for each subsequent attempt.
        step: Duration,
        /// Upper bound on the computed delay.
        max: Duration,
    },
    /// Delay starting at `initial` and multiplied by `multiplier^attempt`,
    /// capped at `max`.
    Exponential {
        /// Delay before attempt `0`.
        initial: Duration,
        /// Geometric growth factor per attempt.
        multiplier: f64,
        /// Upper bound on the computed delay.
        max: Duration,
    },
}

impl BackoffStrategy {
    /// Computes the backoff delay for a zero-based `attempt` index.
    #[must_use]
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        match self {
            Self::Constant(d) => *d,
            Self::Linear { initial, step, max } => {
                let added = step.saturating_mul(attempt);
                initial.saturating_add(added).min(*max)
            }
            Self::Exponential {
                initial,
                multiplier,
                max,
            } => {
                let factor = multiplier.powf(f64::from(attempt));
                let secs = initial.as_secs_f64() * factor;
                // NOTE: Guard against NaN/overflow so `Duration::from_secs_f64` never panics on large attempts.
                if secs.is_nan() || secs < 0.0 {
                    return Duration::ZERO;
                }
                let max_secs = max.as_secs_f64();
                if !secs.is_finite() || secs >= max_secs {
                    return *max;
                }
                Duration::from_secs_f64(secs)
            }
        }
    }
}

/// Composable termination limits for reconnection loops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconnectLimit {
    /// Stops reconnection once `attempt >= N`.
    MaxAttempts(u32),
    /// Stops reconnection once total elapsed time reaches or exceeds `Duration`.
    MaxElapsed(Duration),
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

/// Composable reconnection policy combining a [`BackoffStrategy`] and optional
/// [`ReconnectLimit`] bounds.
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
/// assert_eq!(policy.next_attempt(2, Duration::ZERO), Some(Duration::from_millis(400)));
/// assert_eq!(policy.next_attempt(3, Duration::ZERO), None);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ReconnectPolicy {
    /// Backoff schedule used to compute per-attempt retry delays.
    pub strategy: BackoffStrategy,
    /// Termination limits checked before each retry attempt.
    pub limits: Vec<ReconnectLimit>,
    enabled: bool,
}

impl ReconnectPolicy {
    /// Returns a non-reconnecting policy that fails immediately (used for USB
    /// and fail-fast links).
    #[must_use]
    pub const fn never() -> Self {
        Self {
            strategy: BackoffStrategy::Constant(Duration::ZERO),
            limits: Vec::new(),
            enabled: false,
        }
    }

    /// Returns `true` if this policy allows at least one reconnection attempt.
    #[must_use]
    pub fn is_reconnectable(&self) -> bool {
        if !self.enabled {
            return false;
        }
        for limit in &self.limits {
            match limit {
                ReconnectLimit::MaxAttempts(0) => return false,
                ReconnectLimit::MaxElapsed(max) if max.is_zero() => return false,
                _ => {}
            }
        }
        true
    }

    /// Returns the default policy for BLE detectors: 500 ms initial delay,
    /// 1.5x exponential backoff capped at 10 s, up to 10 attempts or 2 minutes.
    #[must_use]
    pub fn ble_default() -> Self {
        Self::exponential(Duration::from_millis(500), 1.5, Duration::from_secs(10))
            .with_max_attempts(10)
            .with_max_elapsed(Duration::from_secs(120))
    }

    /// Returns the default policy for TCP/HTTP detectors: 500 ms initial delay,
    /// 2.0x exponential backoff capped at 10 s, up to 10 attempts or 2 minutes.
    #[must_use]
    pub fn network_default() -> Self {
        Self::exponential(Duration::from_millis(500), 2.0, Duration::from_secs(10))
            .with_max_attempts(10)
            .with_max_elapsed(Duration::from_secs(120))
    }

    /// Creates an exponential backoff policy with no limits attached yet.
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

    /// Creates a linear backoff policy with no limits attached yet.
    #[must_use]
    pub const fn linear(initial: Duration, step: Duration, max: Duration) -> Self {
        Self {
            strategy: BackoffStrategy::Linear { initial, step, max },
            limits: Vec::new(),
            enabled: true,
        }
    }

    /// Creates a constant-delay backoff policy with no limits attached yet.
    #[must_use]
    pub const fn constant(delay: Duration) -> Self {
        Self {
            strategy: BackoffStrategy::Constant(delay),
            limits: Vec::new(),
            enabled: true,
        }
    }

    /// Attaches a custom [`ReconnectLimit`] to this policy.
    #[must_use]
    pub fn with_limit(mut self, limit: ReconnectLimit) -> Self {
        self.limits.push(limit);
        self
    }

    /// Attaches a [`ReconnectLimit::MaxAttempts`] bound to this policy.
    #[must_use]
    pub fn with_max_attempts(self, attempts: u32) -> Self {
        self.with_limit(ReconnectLimit::MaxAttempts(attempts))
    }

    /// Attaches a [`ReconnectLimit::MaxElapsed`] bound to this policy.
    #[must_use]
    pub fn with_max_elapsed(self, max: Duration) -> Self {
        self.with_limit(ReconnectLimit::MaxElapsed(max))
    }

    /// Evaluates the policy for `attempt` and total `elapsed` time.
    ///
    /// Returns `Some(delay)` to wait before the next attempt, or `None` when
    /// reconnection is disabled or any configured limit has been reached.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_never_policy() {
        let policy = ReconnectPolicy::never();
        assert!(!policy.is_reconnectable());
        assert_eq!(policy.next_attempt(0, Duration::ZERO), None);
    }

    #[test]
    fn test_exponential_backoff() {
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
    fn test_max_elapsed_limit() {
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
    fn test_linear_backoff() {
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
    fn backoff_exponential_and_linear_never_panic_on_huge_attempt() {
        let exp = BackoffStrategy::Exponential {
            initial: Duration::from_millis(500),
            multiplier: 2.0,
            max: Duration::from_secs(10),
        };
        assert_eq!(exp.delay_for_attempt(1000), Duration::from_secs(10));
        assert_eq!(exp.delay_for_attempt(u32::MAX), Duration::from_secs(10));

        let exp_zero = BackoffStrategy::Exponential {
            initial: Duration::ZERO,
            multiplier: 2.0,
            max: Duration::from_secs(10),
        };
        assert_eq!(exp_zero.delay_for_attempt(2000), Duration::ZERO);

        let exp_nan = BackoffStrategy::Exponential {
            initial: Duration::from_millis(100),
            multiplier: f64::NAN,
            max: Duration::from_secs(5),
        };
        assert_eq!(exp_nan.delay_for_attempt(1), Duration::ZERO);

        let lin = BackoffStrategy::Linear {
            initial: Duration::MAX - Duration::from_secs(1),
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
        assert_eq!(zero_const.next_attempt(0, Duration::ZERO), Some(Duration::ZERO));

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
        let zero_elapsed = ReconnectPolicy::constant(Duration::from_millis(1))
            .with_max_elapsed(Duration::ZERO);
        assert!(!zero_elapsed.is_reconnectable());
        assert_eq!(zero_elapsed.next_attempt(0, Duration::ZERO), None);
    }
}
