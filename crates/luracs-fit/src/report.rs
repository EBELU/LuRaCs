//! Rich [`FitReport<X>`] containing converged parameters, covariances,
//! delta-method derived quantities, goodness-of-fit statistics, and curve evaluators.

use std::collections::BTreeMap;

use nalgebra::DMatrix;
use serde::{Deserialize, Serialize};

use crate::error::{FitError, Result};
use crate::params::{ParamKey, Parameters};
use crate::tape::{CompiledModel, EvalScratch};

/// Reason the optimizer stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminationReason {
    /// Relative cost change fell below `ftol`.
    CostTolerance,
    /// Relative parameter step fell below `xtol`.
    StepTolerance,
    /// Infinity-norm of the scaled gradient fell below `gtol`.
    GradientTolerance,
    /// Damping grew beyond the maximum without finding a descent step.
    Stagnated,
    /// Reached `max_iter`.
    MaxIterations,
}

impl TerminationReason {
    #[inline]
    pub const fn is_converged(self) -> bool {
        matches!(
            self,
            Self::CostTolerance | Self::StepTolerance | Self::GradientTolerance
        )
    }
}

/// Value and delta-method $1\sigma$ standard error of a derived component quantity
/// (e.g. `p1_fwhm`, `p1_area`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DerivedValue {
    pub value: f64,
    pub stderr: f64,
}

/// Complete outcome of a model fit.
#[derive(Debug, Clone)]
pub struct FitReport<X = f64>
where
    X: Copy + Send + Sync + 'static,
{
    pub(crate) compiled: CompiledModel<X>,
    pub(crate) phi: Vec<f64>,
    pub(crate) cov_phi: DMatrix<f64>,
    pub params: Parameters,
    pub param_names: Vec<String>,
    pub uncertainties: BTreeMap<String, f64>,
    pub derived: BTreeMap<String, DerivedValue>,
    pub covariance: DMatrix<f64>,
    pub correlation: DMatrix<f64>,
    pub condition_number: f64,
    pub rss: f64,
    pub chisq: f64,
    pub reduced_chisq: Option<f64>,
    pub dof: usize,
    pub r_squared: f64,
    pub adj_r_squared: Option<f64>,
    pub aic: f64,
    pub aicc: Option<f64>,
    pub bic: f64,
    pub niter: usize,
    pub nfev: usize,
    pub njev: usize,
    pub termination: TerminationReason,
    pub at_boundary: Vec<String>,
}

impl<X: Copy + Send + Sync + 'static> FitReport<X> {
    #[inline]
    pub const fn converged(&self) -> bool {
        self.termination.is_converged()
    }

    pub fn value(&self, key: impl ParamKey) -> Result<f64> {
        self.params.value(key)
    }

    pub fn stderr(&self, key: impl ParamKey) -> Result<f64> {
        let name = key.as_param_name();
        self.uncertainties
            .get(name)
            .copied()
            .ok_or_else(|| FitError::UnknownParameter(name.to_owned()))
    }

    pub fn derived(&self, key: impl ParamKey) -> Result<DerivedValue> {
        let name = key.as_param_name();
        self.derived
            .get(name)
            .copied()
            .ok_or_else(|| FitError::UnknownParameter(name.to_owned()))
    }

    /// Evaluate the total fitted model at `x`.
    pub fn eval(&self, x: &[X]) -> Result<Vec<f64>> {
        let mut scratch = EvalScratch::new(&self.compiled, x.len());
        let vals = self.compiled.eval(&mut scratch, x, &self.phi)?;
        Ok(vals.to_vec())
    }

    /// Evaluate every leaf component individually at `x`, keyed by prefix.
    pub fn eval_components(&self, x: &[X]) -> Result<BTreeMap<String, Vec<f64>>> {
        let mut scratch = EvalScratch::new(&self.compiled, x.len());
        self.compiled.eval_components(&mut scratch, x, &self.phi)
    }

    /// Compute the pointwise `sigma_level`-$\sigma$ prediction uncertainty band
    /// `(lower, upper)` around the fitted curve at `x` via
    /// $\sigma_f(x_i) = \sqrt{(\mathbf{J}_\phi \mathbf{\Sigma}_\phi \mathbf{J}_\phi^T)_{ii}}$.
    pub fn eval_uncertainty_band(
        &self,
        x: &[X],
        sigma_level: f64,
    ) -> Result<(Vec<f64>, Vec<f64>)> {
        if !sigma_level.is_finite() || sigma_level < 0.0 {
            return Err(FitError::InvalidConfig(
                "sigma_level must be finite and non-negative",
            ));
        }
        let m = x.len();
        let n_free = self.compiled.n_free();
        let mut scratch = EvalScratch::new(&self.compiled, m);
        let _ = self
            .compiled
            .eval_and_jacobian(&mut scratch, x, &self.phi)?;
        let vals = &scratch.reg_vals[..m];
        let jac_phi = &scratch.reg_jacs[..m * n_free];

        let mut lower = Vec::with_capacity(m);
        let mut upper = Vec::with_capacity(m);
        for i in 0..m {
            let mut var_i = 0.0_f64;
            for a in 0..n_free {
                let ja = jac_phi[a * m + i];
                let mut sum_b = 0.0;
                for b in 0..n_free {
                    sum_b = self.cov_phi[(a, b)].mul_add(jac_phi[b * m + i], sum_b);
                }
                var_i = ja.mul_add(sum_b, var_i);
            }
            let half = sigma_level * var_i.max(0.0).sqrt();
            lower.push(vals[i] - half);
            upper.push(vals[i] + half);
        }
        Ok((lower, upper))
    }
}
