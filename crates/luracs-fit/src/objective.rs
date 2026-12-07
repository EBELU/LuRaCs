//! Weighting schemes (including a dedicated unweighted OLS fast path) and
//! robust M-estimator loss functions.

use crate::error::{FitError, Result};

/// Statistical objective minimized by a [`Solver`](crate::solver::Solver).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Objective {
    /// Weighted or unweighted least squares with optional robust [`Loss`].
    #[default]
    LeastSquares,
    /// Exact Poisson maximum-likelihood Cash deviance ($C$-statistic):
    /// $C(\theta) = 2\sum_i \left[f_i - y_i - y_i \ln(f_i / y_i)\right]$.
    PoissonCash,
}

/// Residual weighting mode for least-squares objectives.
#[derive(Debug, Clone, Default)]
pub enum Weights {
    /// Ordinary (unweighted) least squares: $w_i = 1$.
    /// Uses a dedicated fast path that skips weight multiplications and defaults
    /// `scale_covar = true` ($s^2 = \text{RSS}/\text{dof}$).
    #[default]
    Unweighted,
    /// Per-point standard deviations $\sigma_i$ ($w_i = 1 / \sigma_i^2$).
    Sigma(Vec<f64>),
    /// Direct non-negative weights $w_i$ ($\sqrt{w_i}$ applied to residuals).
    Direct(Vec<f64>),
    /// Neyman Poisson weights: $w_i = 1 / \max(y_i, \text{floor})$.
    PoissonNeyman { floor: f64 },
}

impl Weights {
    /// Resolve `sqrt(w_i)` values into a flat slice, or `None` for the
    /// unweighted OLS fast path.
    pub(crate) fn resolve_sqrt_weights(&self, y: &[f64]) -> Result<Option<Vec<f64>>> {
        match self {
            Self::Unweighted => Ok(None),
            Self::Sigma(sigmas) => {
                if sigmas.len() != y.len() {
                    return Err(FitError::LengthMismatch {
                        field: "sigma",
                        expected: y.len(),
                        got: sigmas.len(),
                    });
                }
                let mut out = Vec::with_capacity(y.len());
                for &s in sigmas {
                    if !s.is_finite() || s < 0.0 {
                        return Err(FitError::NonFiniteInput("sigma"));
                    }
                    out.push(if s == 0.0 { 1.0 } else { 1.0 / s });
                }
                Ok(Some(out))
            }
            Self::Direct(ws) => {
                if ws.len() != y.len() {
                    return Err(FitError::LengthMismatch {
                        field: "weights",
                        expected: y.len(),
                        got: ws.len(),
                    });
                }
                let mut out = Vec::with_capacity(y.len());
                for &w in ws {
                    if !w.is_finite() || w < 0.0 {
                        return Err(FitError::NonFiniteInput("weights"));
                    }
                    out.push(w.sqrt());
                }
                Ok(Some(out))
            }
            Self::PoissonNeyman { floor } => {
                if !floor.is_finite() || *floor <= 0.0 {
                    return Err(FitError::NonFiniteInput("poisson floor"));
                }
                Ok(Some(
                    y.iter().map(|&yi| 1.0 / yi.max(*floor).sqrt()).collect(),
                ))
            }
        }
    }

    /// Default covariance scaling behavior: `true` for unweighted OLS, `false`
    /// when explicit statistical weights/sigmas are supplied.
    pub const fn default_scale_covar(&self) -> bool {
        matches!(self, Self::Unweighted)
    }
}

/// Robust M-estimator loss function applied to squared weighted residuals $s = r_i^2$.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Loss {
    /// Standard quadratic loss $\rho(s) = s$.
    #[default]
    Linear,
    /// Smooth L1 approximation $\rho(s) = 2 c^2 (\sqrt{1 + s/c^2} - 1)$.
    SoftL1(f64),
    /// Huber loss: quadratic for $|r| \le c$, linear for $|r| > c$.
    Huber(f64),
    /// Heavy-tailed Lorentzian/Cauchy loss $\rho(s) = c^2 \ln(1 + s/c^2)$.
    Cauchy(f64),
    /// Redescending arctan loss $\rho(s) = c^2 \arctan(s/c^2)$.
    Arctan(f64),
}

impl Loss {
    /// Evaluate `(rho(s), rho'(s))` for squared residual `s = r * r`.
    #[inline]
    pub fn eval_rho_and_deriv(self, s: f64) -> (f64, f64) {
        match self {
            Self::Linear => (s, 1.0),
            Self::SoftL1(c) => {
                let c2 = c * c;
                let t = (1.0 + s / c2).sqrt();
                (2.0 * c2 * (t - 1.0), 1.0 / t)
            }
            Self::Huber(c) => {
                let c2 = c * c;
                if s <= c2 {
                    (s, 1.0)
                } else {
                    let r = s.sqrt();
                    (c2.mul_add(-1.0, 2.0 * c * r), c / r)
                }
            }
            Self::Cauchy(c) => {
                let c2 = c * c;
                let denom = 1.0 + s / c2;
                (c2 * denom.ln(), 1.0 / denom)
            }
            Self::Arctan(c) => {
                let c2 = c * c;
                let z = s / c2;
                (c2 * z.atan(), 1.0 / z.mul_add(z, 1.0))
            }
        }
    }

    #[inline]
    pub const fn is_linear(self) -> bool {
        matches!(self, Self::Linear)
    }
}
