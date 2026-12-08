//! Rich [`FitReport<X>`] containing converged parameters, covariances,
//! delta-method derived quantities, goodness-of-fit statistics, and curve evaluators.

use std::collections::BTreeMap;

use nalgebra::DMatrix;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use statrs::distribution::{ChiSquared, ContinuousCDF, FisherSnedecor, Normal, StudentsT};

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::params::{ParamKey, Parameters};
use crate::tape::{CompiledModel, EvalScratch};

/// Reason the optimizer stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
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
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DerivedValue {
    pub value: f64,
    pub stderr: f64,
}

/// Outcome of a nested-model $F$-test comparing a full model against a restricted model.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FTestResult {
    pub f_stat: f64,
    pub p_value: f64,
    pub df_num: usize,
    pub df_den: usize,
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
    pub(crate) scale_covar: bool,
    pub(crate) objective: Objective,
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
    /// Upper-tail goodness-of-fit survival probability $P(\chi^2_{\text{dof}} \ge \chi^2_{\text{obs}})$
    /// when `dof > 0` and observation variances are known (`scale_covar == false` or `Objective::PoissonCash`).
    /// `None` for unweighted / variance-scaled OLS where residual variance is estimated from the data.
    pub p_value: Option<f64>,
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

    #[inline]
    pub(crate) const fn uses_student_t(&self) -> bool {
        self.scale_covar && matches!(self.objective, Objective::LeastSquares)
    }

    pub(crate) fn validate_confidence(confidence: f64) -> Result<()> {
        if !confidence.is_finite() || confidence <= 0.0 || confidence >= 1.0 {
            return Err(FitError::InvalidConfig(
                "confidence level must be finite and strictly in (0, 1)",
            ));
        }
        Ok(())
    }

    fn student_t_critical(dof: usize, confidence: f64) -> Result<f64> {
        Self::validate_confidence(confidence)?;
        if dof == 0 {
            return Err(FitError::InvalidConfig(
                "Student-t interval requires residual degrees of freedom dof > 0",
            ));
        }
        let dist = StudentsT::new(0.0, 1.0, dof as f64)
            .map_err(|_| FitError::InvalidConfig("invalid Student-t degrees of freedom"))?;
        Ok(dist.inverse_cdf(0.5f64.mul_add(confidence, 0.5)))
    }

    fn normal_critical(confidence: f64) -> Result<f64> {
        Self::validate_confidence(confidence)?;
        let dist = Normal::new(0.0, 1.0)
            .map_err(|_| FitError::InvalidConfig("failed to construct standard normal"))?;
        Ok(dist.inverse_cdf(0.5f64.mul_add(confidence, 0.5)))
    }

    fn critical_multiplier(&self, confidence: f64) -> Result<f64> {
        if self.uses_student_t() {
            Self::student_t_critical(self.dof, confidence)
        } else {
            Self::normal_critical(confidence)
        }
    }

    /// Two-sided Wald $p$-value testing $H_0: \theta = 0$ for parameter `key`.
    ///
    /// Uses Student's $t_{\text{dof}}$ distribution when residual variance was estimated
    /// (`scale_covar == true` under `Objective::LeastSquares`) and $\mathcal{N}(0, 1)$
    /// when observation variances are known or under `Objective::PoissonCash`.
    pub fn param_p_value(&self, key: impl ParamKey) -> Result<Option<f64>> {
        self.param_p_value_against(key, 0.0)
    }

    /// Two-sided Wald $p$-value testing $H_0: \theta = \text{null\_value}$ for parameter `key`.
    pub fn param_p_value_against(
        &self,
        key: impl ParamKey,
        null_value: f64,
    ) -> Result<Option<f64>> {
        if !null_value.is_finite() {
            return Err(FitError::InvalidConfig("null_value must be finite"));
        }
        let name = key.as_param_name();
        let val = self.value(name)?;
        let se = self.stderr(name)?;
        let delta = (val - null_value).abs();
        if !se.is_finite() || se <= 0.0 {
            return Ok((delta == 0.0).then_some(1.0));
        }
        let stat = delta / se;
        if self.uses_student_t() {
            if self.dof == 0 {
                return Ok(None);
            }
            let Ok(dist) = StudentsT::new(0.0, 1.0, self.dof as f64) else {
                return Ok(None);
            };
            Ok(Some((2.0 * dist.sf(stat)).clamp(0.0, 1.0)))
        } else {
            let Ok(dist) = Normal::new(0.0, 1.0) else {
                return Ok(None);
            };
            Ok(Some((2.0 * dist.sf(stat)).clamp(0.0, 1.0)))
        }
    }

    /// Symmetric Wald confidence interval `(lower, upper)` at coverage `confidence` $\in (0, 1)$
    /// (e.g. `0.95` for 95%).
    ///
    /// Automatically uses the exact small-sample Student-$t_{\text{dof}}$ quantile when
    /// residual variance was estimated (`scale_covar == true` under `Objective::LeastSquares`),
    /// and the standard Normal quantile when variances are known or under `Objective::PoissonCash`.
    pub fn confidence_interval(
        &self,
        key: impl ParamKey,
        confidence: f64,
    ) -> Result<(f64, f64)> {
        let name = key.as_param_name();
        let val = self.value(name)?;
        let se = self.stderr(name)?;
        let crit = self.critical_multiplier(confidence)?;
        Ok((crit.mul_add(-se, val), crit.mul_add(se, val)))
    }

    /// Explicit small-sample Student-$t_{\text{dof}}$ symmetric confidence interval
    /// `(lower, upper)` at coverage `confidence` $\in (0, 1)$, regardless of `scale_covar`.
    pub fn student_t_interval(&self, key: impl ParamKey, confidence: f64) -> Result<(f64, f64)> {
        let name = key.as_param_name();
        let val = self.value(name)?;
        let se = self.stderr(name)?;
        let crit = Self::student_t_critical(self.dof, confidence)?;
        Ok((crit.mul_add(-se, val), crit.mul_add(se, val)))
    }

    /// Pointwise confidence band `(lower, upper)` around the fitted curve at coverage
    /// `confidence` $\in (0, 1)$, using the Student-$t_{\text{dof}}$ or Normal critical multiplier.
    pub fn eval_confidence_band(
        &self,
        x: &[X],
        confidence: f64,
    ) -> Result<(Vec<f64>, Vec<f64>)> {
        let crit = self.critical_multiplier(confidence)?;
        self.eval_uncertainty_band(x, crit)
    }

    /// Nested-model $F$-test comparing `self` (full model) against `restricted`
    /// (a simpler nested model with `restricted.dof > self.dof` fit to the same data).
    pub fn f_test(&self, restricted: &Self) -> Result<FTestResult> {
        if self.dof == 0 {
            return Err(FitError::InvalidConfig(
                "f_test requires full model dof > 0",
            ));
        }
        if restricted.dof <= self.dof {
            return Err(FitError::InvalidConfig(
                "f_test requires restricted.dof > full.dof",
            ));
        }
        let df_num = restricted.dof - self.dof;
        let df_den = self.dof;
        if self.chisq <= 0.0 {
            let (f_stat, p_value) = if restricted.chisq <= 0.0 {
                (0.0, 1.0)
            } else {
                (f64::INFINITY, 0.0)
            };
            return Ok(FTestResult {
                f_stat,
                p_value,
                df_num,
                df_den,
            });
        }
        let delta = (restricted.chisq - self.chisq).max(0.0);
        let f_stat = (delta / (df_num as f64)) / (self.chisq / (df_den as f64));
        let dist = FisherSnedecor::new(df_num as f64, df_den as f64)
            .map_err(|_| FitError::InvalidConfig("invalid F-distribution degrees of freedom"))?;
        let p_value = dist.sf(f_stat).clamp(0.0, 1.0);
        Ok(FTestResult {
            f_stat,
            p_value,
            df_num,
            df_den,
        })
    }
}

pub(crate) fn compute_gof_p_value(
    chisq: f64,
    dof: usize,
    scale_covar: bool,
    objective: Objective,
) -> Option<f64> {
    if dof == 0
        || (scale_covar && matches!(objective, Objective::LeastSquares))
        || !chisq.is_finite()
    {
        return None;
    }
    let dist = ChiSquared::new(dof as f64).ok()?;
    Some(dist.sf(chisq.max(0.0)).clamp(0.0, 1.0))
}
