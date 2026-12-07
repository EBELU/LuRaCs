//! Asymmetric 1D profile-likelihood / profile-$\chi^2$ confidence intervals
//! (`FitReport::profile_confidence_interval`).
//!
//! Unlike symmetric Wald intervals ($\hat{\theta} \pm z\sigma$), profile
//! intervals fix one parameter at trial offsets while re-optimizing all other
//! free parameters, capturing true nonlinear asymmetry (e.g. Bortel tail $\tau$
//! or low-count Poisson amplitudes).

use serde::{Deserialize, Serialize};

use crate::error::{FitError, Result};
use crate::objective::{Loss, Objective, Weights};
use crate::params::ParamKey;
use crate::report::FitReport;
use crate::solvers::{PoissonFisher, TrustRegionLm};

/// Options controlling a 1D profile-likelihood / profile-$\chi^2$ scan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileOptions {
    pub weights: Weights,
    pub loss: Loss,
    pub objective: Objective,
    pub sigma_level: f64,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        Self {
            weights: Weights::Unweighted,
            loss: Loss::Linear,
            objective: Objective::LeastSquares,
            sigma_level: 1.0,
        }
    }
}

/// Result of a 1D profile-likelihood / profile-$\chi^2$ confidence interval scan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileInterval {
    pub param: String,
    pub best: f64,
    pub lower: f64,
    pub upper: f64,
    pub sigma_level: f64,
    pub lower_at_bound: bool,
    pub upper_at_bound: bool,
}

impl<X: Copy + Send + Sync + 'static> FitReport<X> {
    /// Compute an asymmetric 1D profile confidence interval for `key` at
    /// `options.sigma_level` (e.g. `1.0` for 68.3%, `2.0` for 95.4%).
    ///
    /// Re-optimizes all other free parameters at each trial value of `key`
    /// until the profile statistic increases by $\Delta S$:
    /// - `Objective::PoissonCash` or unscaled WLS: $\Delta S = \sigma_{\text{level}}^2$ (Wilks' theorem).
    /// - Scaled unweighted OLS (`scale_covar = true`): $\Delta \chi^2 = \sigma_{\text{level}}^2 \cdot \chi^2_{\min} / \text{dof}$.
    pub fn profile_confidence_interval(
        &self,
        key: impl ParamKey,
        x: &[X],
        y: &[f64],
        options: &ProfileOptions,
    ) -> Result<ProfileInterval> {
        let weights = &options.weights;
        let loss = options.loss;
        let objective = options.objective;
        let sigma_level = options.sigma_level;
        if !sigma_level.is_finite() || sigma_level <= 0.0 {
            return Err(FitError::InvalidConfig(
                "ProfileOptions::sigma_level must be finite and strictly positive",
            ));
        }
        loss.validate()?;

        let name = key.as_param_name();
        let best = self.value(name)?;
        let param_idx = self
            .compiled
            .mapping
            .index_of(name)
            .ok_or_else(|| FitError::UnknownParameter(name.to_owned()))?;
        if !matches!(
            self.compiled.mapping.roles[param_idx],
            crate::params::ParamRole::Free { .. }
        ) {
            return Err(FitError::InvalidConfig(
                "profile_confidence_interval requires a free (unfixed, untied) target parameter",
            ));
        }
        let p_meta = self
            .params
            .get(name)
            .ok_or_else(|| FitError::UnknownParameter(name.to_owned()))?;
        let min_b = p_meta.min;
        let max_b = p_meta.max;

        let stderr = self.stderr(name)?.max(1e-5 * best.abs().max(1.0));
        let base_stat = self.chisq;

        let delta_target = match objective {
            Objective::PoissonCash => sigma_level * sigma_level,
            Objective::LeastSquares => {
                if weights.default_scale_covar() {
                    let s2 = self.reduced_chisq.unwrap_or(1.0).max(1e-12);
                    sigma_level * sigma_level * s2
                } else {
                    sigma_level * sigma_level
                }
            }
        };

        let eval_profile_delta = |trial_val: f64| -> Option<f64> {
            let mut p_fixed = self.params.clone();
            p_fixed.fix(name, trial_val).ok()?;
            // If no other free parameters remain, evaluate the statistic directly
            let compiled = self.compiled.source_model.compile(&p_fixed).ok()?;
            if compiled.n_free() == 0 {
                let mut sc = crate::tape::EvalScratch::new(&compiled, x.len());
                let vals = compiled.eval(&mut sc, x, &[]).ok()?;
                let sw = weights.resolve_sqrt_weights(y).ok()?;
                let c = crate::solvers::common::eval_scalar_cost(
                    vals,
                    y,
                    sw.as_deref(),
                    loss,
                    objective,
                )
                .ok()?;
                return Some(2.0f64.mul_add(c, -base_stat).max(0.0));
            }
            let builder = self
                .compiled
                .source_model
                .fit(&p_fixed, x, y)
                .weights(weights.clone())
                .loss(loss)
                .objective(objective);
            let rep = match objective {
                Objective::LeastSquares => builder
                    .solver(TrustRegionLm::default().with_max_iter(100))
                    .run()
                    .ok()?,
                Objective::PoissonCash => builder
                    .solver(PoissonFisher::default().with_max_iter(100))
                    .run()
                    .ok()?,
            };
            Some((rep.chisq - base_stat).max(0.0))
        };

        let find_bound = |dir: f64, limit: f64| -> (f64, bool) {
            let mut lo_v = best;
            let mut step = stderr * sigma_level;
            let mut hi_v = best;
            let mut bracketed = false;

            for _ in 0..16 {
                let mut cand = dir.mul_add(step, best);
                let hit_limit = if (dir > 0.0 && cand >= limit) || (dir < 0.0 && cand <= limit) {
                    cand = limit;
                    true
                } else {
                    false
                };

                if let Some(d) = eval_profile_delta(cand) {
                    if d >= delta_target {
                        hi_v = cand;
                        bracketed = true;
                        break;
                    }
                    lo_v = cand;
                } else {
                    // Trial point stepped into an infeasible / non-finite region:
                    // bracket against `lo_v` and bisect back toward feasibility.
                    hi_v = cand;
                    bracketed = true;
                    break;
                }
                if hit_limit {
                    return (limit, true);
                }
                step *= 2.0;
            }

            if !bracketed {
                return (hi_v, false);
            }

            // Refine root with bisection to ~1e-3 * stderr
            let tol = 1e-3 * stderr;
            for _ in 0..24 {
                if (hi_v - lo_v).abs() <= tol {
                    break;
                }
                let mid = 0.5 * (lo_v + hi_v);
                if let Some(d) = eval_profile_delta(mid) {
                    if d >= delta_target {
                        hi_v = mid;
                    } else {
                        lo_v = mid;
                    }
                } else {
                    hi_v = mid;
                }
            }
            (0.5 * (lo_v + hi_v), false)
        };

        let (lower, lower_at_bound) = find_bound(-1.0, min_b);
        let (upper, upper_at_bound) = find_bound(1.0, max_b);

        Ok(ProfileInterval {
            param: name.to_owned(),
            best,
            lower,
            upper,
            sigma_level,
            lower_at_bound,
            upper_at_bound,
        })
    }
}
