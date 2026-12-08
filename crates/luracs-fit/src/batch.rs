//! Zero-allocation batch fitting across many datasets sharing a [`CompiledModel<X>`].
//!
//! When the `parallel` Cargo feature is enabled (default), worker threads reuse
//! one thread-local [`EvalScratch`] via `rayon::iter::ParallelIterator::map_init`,
//! avoiding per-fit heap allocations and lock contention.

use crate::error::{FitError, Result};
use crate::objective::{Loss, Objective, Weights};
use crate::report::FitReport;
use crate::solver::{FitProblem, Solver};
use crate::tape::{CompiledModel, EvalScratch};

/// Configuration for batch-fitting many `y` slices sharing a common `x` grid.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BatchConfig {
    /// Robust M-estimator loss function applied to least-squares residuals.
    pub loss: Loss,
    /// Statistical objective minimized for each dataset in the batch.
    pub objective: Objective,
    /// Override covariance scaling (`None` uses the weighting scheme's default:
    /// `true` for unweighted OLS, `false` when explicit weights/sigmas are supplied).
    pub scale_covar: Option<bool>,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            loss: Loss::Linear,
            objective: Objective::LeastSquares,
            scale_covar: None,
        }
    }
}

impl<X: Copy + Send + Sync + 'static> CompiledModel<X> {
    /// Fit this compiled model to a slice of independent datasets `(y_k, weights_k)`
    /// sharing the same domain `x`.
    ///
    /// # Example
    /// ```
    /// use rslmfit::models::Linear;
    /// use rslmfit::{BatchConfig, Model, TrustRegionLm, Weights};
    ///
    /// let line = Linear::new("l_");
    /// let model = Model::leaf(line.clone());
    /// let params = model.make_params().unwrap();
    /// let compiled = model.compile(&params).unwrap();
    ///
    /// let x = [0.0, 1.0, 2.0, 3.0];
    /// let y1 = [1.0, 3.0, 5.0, 7.0];
    /// let y2 = [2.0, 2.5, 3.0, 3.5];
    /// let datasets = [(&y1[..], Weights::Unweighted), (&y2[..], Weights::Unweighted)];
    ///
    /// let reports = compiled.fit_batch(
    ///     &TrustRegionLm::default(),
    ///     &x,
    ///     &datasets,
    ///     &BatchConfig::default(),
    /// );
    /// assert!((reports[0].as_ref().unwrap().value(line.slope()).unwrap() - 2.0).abs() < 1e-8);
    /// assert!((reports[1].as_ref().unwrap().value(line.slope()).unwrap() - 0.5).abs() < 1e-8);
    /// ```
    pub fn fit_batch<S: Solver<X>>(
        &self,
        solver: &S,
        x: &[X],
        datasets: &[(&[f64], Weights)],
        config: &BatchConfig,
    ) -> Vec<Result<FitReport<X>>> {
        let solve_one = |scratch: &mut EvalScratch, (y, weights): &(&[f64], Weights)| -> Result<FitReport<X>> {
            if x.len() != y.len() {
                return Err(FitError::LengthMismatch {
                    field: "y",
                    expected: x.len(),
                    got: y.len(),
                });
            }
            if y.iter().any(|v| !v.is_finite()) {
                return Err(FitError::NonFiniteInput("y"));
            }
            config.loss.validate()?;
            let sw = weights.resolve_sqrt_weights(y)?;
            let scale_covar = config
                .scale_covar
                .unwrap_or_else(|| weights.default_scale_covar());
            let problem = FitProblem {
                x,
                y,
                sqrt_weights: sw.as_deref(),
                loss: config.loss,
                objective: config.objective,
                scale_covar,
            };
            solver.solve(self, &problem, scratch)
        };

        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            datasets
                .par_iter()
                .map_init(|| EvalScratch::new(self, x.len()), solve_one)
                .collect()
        }

        #[cfg(not(feature = "parallel"))]
        {
            let mut scratch = EvalScratch::new(self, x.len());
            datasets
                .iter()
                .map(|ds| solve_one(&mut scratch, ds))
                .collect()
        }
    }
}
