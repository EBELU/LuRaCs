//! Typed error definitions for `rslmfit`.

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
        /// Name of the parameter with invalid bounds.
        name: String,
        /// Supplied lower bound.
        min: f64,
        /// Supplied upper bound.
        max: f64,
    },

    /// A parameter tie graph contains a cycle.
    #[error("cyclic parameter tie involving `{0}`")]
    CyclicTie(String),

    /// Input arrays (`x`, `y`, `weights`/`sigma`) did not have matching lengths.
    #[error("input length mismatch: expected {expected}, got {got} ({field})")]
    LengthMismatch {
        /// Name of the mismatched input slice (`"y"`, `"sigma"`, `"weights"`, `"phi"`, etc.).
        field: &'static str,
        /// Expected number of elements.
        expected: usize,
        /// Actual number of elements supplied.
        got: usize,
    },

    /// Fewer data points than free parameters (underdetermined system).
    #[error("not enough data points: got {data_points}, need at least {free_params}")]
    NotEnoughData {
        /// Number of supplied data points.
        data_points: usize,
        /// Number of free parameters in the compiled model.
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
        /// Name of the solver backend.
        solver: &'static str,
        /// Name of the requested statistical objective.
        objective: &'static str,
    },

    /// Invalid solver, weight, loss, or profile-interval configuration.
    #[error("invalid fit configuration: {0}")]
    InvalidConfig(&'static str),
}

/// Convenience alias used throughout `rslmfit`.
pub type Result<T> = std::result::Result<T, FitError>;
