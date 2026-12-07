//! Pluggable [`Solver<X>`] trait and fluent [`FitBuilder`] API.

use crate::error::{FitError, Result};
use crate::expr::Model;
use crate::objective::{Loss, Objective, Weights};
use crate::params::Parameters;
use crate::report::FitReport;
use crate::solvers::{PoissonFisher, TrustRegionLm};
use crate::tape::{CompiledModel, EvalScratch};

/// Configuration passed into any [`Solver<X>`] implementation.
#[derive(Debug, Clone)]
pub struct FitProblem<'a, X: Copy + Send + Sync + 'static> {
    pub x: &'a [X],
    pub y: &'a [f64],
    pub sqrt_weights: Option<&'a [f64]>,
    pub loss: Loss,
    pub objective: Objective,
    pub scale_covar: bool,
}

/// Pluggable optimization backend operating on a [`CompiledModel<X>`] and
/// reusable [`EvalScratch`].
pub trait Solver<X: Copy + Send + Sync + 'static>: std::fmt::Debug + Send + Sync {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>>;
}

/// Fluent builder returned by [`Model::fit`].
#[derive(Debug)]
pub struct FitBuilder<'a, X: Copy + Send + Sync + 'static = f64> {
    model: Model<X>,
    params: &'a Parameters,
    x: &'a [X],
    y: &'a [f64],
    weights: Weights,
    loss: Loss,
    objective: Objective,
    scale_covar: Option<bool>,
    solver: Option<Box<dyn Solver<X>>>,
}

impl<'a, X: Copy + Send + Sync + 'static> FitBuilder<'a, X> {
    pub fn new(model: Model<X>, params: &'a Parameters, x: &'a [X], y: &'a [f64]) -> Self {
        Self {
            model,
            params,
            x,
            y,
            weights: Weights::Unweighted,
            loss: Loss::Linear,
            objective: Objective::LeastSquares,
            scale_covar: None,
            solver: None,
        }
    }

    pub fn weights(mut self, weights: Weights) -> Self {
        self.weights = weights;
        self
    }

    pub const fn loss(mut self, loss: Loss) -> Self {
        self.loss = loss;
        self
    }

    pub const fn objective(mut self, objective: Objective) -> Self {
        self.objective = objective;
        self
    }

    pub const fn scale_covar(mut self, scale: bool) -> Self {
        self.scale_covar = Some(scale);
        self
    }

    pub fn solver(mut self, solver: impl Solver<X> + 'static) -> Self {
        self.solver = Some(Box::new(solver));
        self
    }

    /// Compile the model, validate inputs, and run the configured solver.
    pub fn run(self) -> Result<FitReport<X>> {
        if self.x.len() != self.y.len() {
            return Err(FitError::LengthMismatch {
                field: "y",
                expected: self.x.len(),
                got: self.y.len(),
            });
        }
        if self.y.iter().any(|v| !v.is_finite()) {
            return Err(FitError::NonFiniteInput("y"));
        }
        self.loss.validate()?;

        let compiled = self.model.compile(self.params)?;
        let n_free = compiled.n_free();
        if n_free == 0 {
            return Err(FitError::NoFreeParameters);
        }
        if self.y.len() < n_free {
            return Err(FitError::NotEnoughData {
                data_points: self.y.len(),
                free_params: n_free,
            });
        }

        let sqrt_weights = self.weights.resolve_sqrt_weights(self.y)?;
        let scale_covar = self.scale_covar.unwrap_or_else(|| {
            self.objective == Objective::LeastSquares && self.weights.default_scale_covar()
        });

        let problem = FitProblem {
            x: self.x,
            y: self.y,
            sqrt_weights: sqrt_weights.as_deref(),
            loss: self.loss,
            objective: self.objective,
            scale_covar,
        };
        let mut scratch = EvalScratch::new(&compiled, self.x.len());
        let solver: Box<dyn Solver<X>> = self.solver.unwrap_or_else(|| match self.objective {
            Objective::LeastSquares => Box::new(TrustRegionLm::default()),
            Objective::PoissonCash => Box::new(PoissonFisher::default()),
        });
        solver.solve(&compiled, &problem, &mut scratch)
    }
}
