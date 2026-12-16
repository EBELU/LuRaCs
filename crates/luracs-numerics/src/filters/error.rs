//! Error types for 1-D signal filtering routines.

use thiserror::Error;

/// Error returned when filter parameters or input signals violate preconditions.
#[derive(Debug, Error, PartialEq)]
pub enum FilterError {
    /// Input signal slice is empty.
    #[error("signal must not be empty")]
    EmptySignal,
    /// Convolution or correlation kernel slice is empty.
    #[error("kernel must not be empty")]
    EmptyKernel,
    /// Window or kernel length is zero or even (must be positive and odd).
    #[error("window_size / kernel length must be a positive odd number (got {0})")]
    EvenWindow(usize),
    /// Gaussian standard deviation is non-positive or non-finite.
    #[error("sigma must be positive and finite (got {0})")]
    InvalidSigma(f64),
    /// Polynomial order is greater than or equal to the window length.
    #[error("polyorder ({polyorder}) must be < window_length ({window})")]
    PolyorderTooLarge {
        /// Requested polynomial order.
        polyorder: usize,
        /// Supplied window length.
        window: usize,
    },
    /// Requested derivative order exceeds the polynomial order.
    #[error("deriv ({deriv}) must be <= polyorder ({polyorder})")]
    DerivTooLarge {
        /// Requested derivative order.
        deriv: usize,
        /// Supplied polynomial order.
        polyorder: usize,
    },
    /// Signal is too short for reflection padding (`signal.len() <= window_length / 2`).
    #[error("signal length ({signal}) must be > half window_length ({half})")]
    SignalTooShort {
        /// Input signal length.
        signal: usize,
        /// Half window length (`window_length / 2`).
        half: usize,
    },
    /// SVD pseudo-inverse of the Vandermonde design matrix failed to converge.
    #[error("pseudo-inverse of Vandermonde matrix failed (SVD did not converge)")]
    PinvFailed,
}

/// Convenience `Result` alias for [`FilterError`].
pub type FilterResult<T> = std::result::Result<T, FilterError>;
