//! Shared error types for 1D digital filters.

use thiserror::Error;

/// Errors returned by 1D digital filtering routines.
#[derive(Debug, Error, PartialEq)]
pub enum FilterError {
    /// Input signal slice was empty.
    #[error("signal must not be empty")]
    EmptySignal,
    /// Convolution/correlation kernel slice was empty.
    #[error("kernel must not be empty")]
    EmptyKernel,
    /// Window or kernel length was zero or even (filters require a positive odd length).
    #[error("window_size / kernel length must be a positive odd number (got {0})")]
    EvenWindow(usize),
    /// Gaussian standard deviation `sigma` was non-positive or non-finite.
    #[error("sigma must be positive and finite (got {0})")]
    InvalidSigma(f64),
    /// Polynomial order was greater than or equal to the window length.
    #[error("polyorder ({polyorder}) must be < window_length ({window})")]
    PolyorderTooLarge {
        /// Requested polynomial order.
        polyorder: usize,
        /// Requested odd window length.
        window: usize,
    },
    /// Derivative order exceeded the polynomial order.
    #[error("deriv ({deriv}) must be <= polyorder ({polyorder})")]
    DerivTooLarge {
        /// Requested derivative order.
        deriv: usize,
        /// Requested polynomial order.
        polyorder: usize,
    },
    /// Signal length did not exceed half the window length required for reflection padding.
    #[error("signal length ({signal}) must be > half window_length ({half})")]
    SignalTooShort {
        /// Length of the input signal.
        signal: usize,
        /// Half window length (`window_length / 2`).
        half: usize,
    },
    /// SVD failed to compute the Vandermonde pseudo-inverse.
    #[error("pseudo-inverse of Vandermonde matrix failed (SVD did not converge)")]
    PinvFailed,
}

/// Convenience result alias for [`FilterError`].
pub type FilterResult<T> = std::result::Result<T, FilterError>;
