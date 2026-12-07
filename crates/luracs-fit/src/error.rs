//! Typed error definitions for `luracs-fit`.

use thiserror::Error;

/// Unified error type returned by model construction, parameter compilation,
/// and optimization routines.
#[derive(Debug, Error)]
pub enum FitError {
    /// Two components in the same model registered the same full parameter name.
    #[error("duplicate parameter name `{0}` (use distinct component prefixes)")]
    DuplicateParameter(String),

    /// A parameter or derived quantity name was not found in the registry.
    #[error("unknown parameter `{0}`")]
    UnknownParameter(String),

    /// Parameter bounds were inverted (`min > max`) or non-finite where invalid.
    #[error("invalid bounds for parameter `{name}`: min={min}, max={max}")]
    InvalidBounds {
        name: String,
        min: f64,
        max: f64,
    },

    /// A parameter tie graph contains a cycle.
    #[error("cyclic parameter tie involving `{0}`")]
    CyclicTie(String),

    /// Input arrays (`x`, `y`, `weights`/`sigma`) did not have matching lengths.
    #[error("input length mismatch: expected {expected}, got {got} ({field})")]
    LengthMismatch {
        field: &'static str,
        expected: usize,
        got: usize,
    },

    /// Fewer data points than free parameters (underdetermined system).
    #[error("not enough data points: got {data_points}, need at least {free_params}")]
    NotEnoughData {
        data_points: usize,
        free_params: usize,
    },

    /// No free parameters are available to optimize (all fixed or tied).
    #[error("no free parameters to optimize")]
    NoFreeParameters,

    /// Input data or initial parameters contain `NaN` or `±Inf`.
    #[error("non-finite value in {0}")]
    NonFiniteInput(&'static str),

    /// Model evaluation or Jacobian produced `NaN` or `±Inf`.
    #[error("model evaluation produced non-finite values")]
    NonFiniteEvaluation,

    /// Covariance matrix could not be formed or inverted cleanly.
    #[error("singular normal matrix; covariance could not be estimated")]
    SingularCovariance,

    /// Solver does not support the requested statistical objective.
    #[error("solver `{solver}` does not support objective `{objective}`")]
    IncompatibleObjective {
        solver: &'static str,
        objective: &'static str,
    },

    /// Invalid solver, weight, loss, or profile-interval configuration.
    #[error("invalid fit configuration: {0}")]
    InvalidConfig(&'static str),
}

/// Convenience alias used throughout `luracs-fit`.
pub type Result<T> = std::result::Result<T, FitError>;
