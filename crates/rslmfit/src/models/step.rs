//! Step-function continuum components (`ErfcStep` and `LogisticStep`).
//!
//! `ErfcStep` models the Compton small-angle scattering baseline step beneath
//! strong photopeaks:
//! $$B_{\text{step}}(x) = \frac{S}{2}\,\operatorname{erfc}\!\left(\frac{x - \mu}{\sqrt{2}\sigma}\right)$$
//! Typically tied via `Tie::alias(peak.center())` and `Tie::alias(peak.sigma())`.

use std::f64::consts::{FRAC_2_SQRT_PI, SQRT_2};

use crate::autodiff::{Jet2, Scalar};
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{ParamId, Parameters};
use crate::special;

fn step_guess_vals(x: &[f64], y: &[f64]) -> Option<(f64, f64, f64)> {
    let n = x.len();
    if n < 4 || n != y.len() {
        return None;
    }
    let q = (n / 4).max(1);
    let left_mean = y[..q].iter().sum::<f64>() / (q as f64);
    let right_mean = y[n - q..].iter().sum::<f64>() / (q as f64);
    let step = left_mean - right_mean;
    let center = 0.5 * (x[0] + x[n - 1]);
    let width = ((x[n - 1] - x[0]).abs() / 10.0).max(1e-4);
    Some((step, center, width))
}

const ERFC_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("step", 0.0, ParamLinearity::Linear),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("sigma", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

/// Complementary error-function step continuum:
/// $f(x) = \frac{S}{2}\,\operatorname{erfc}\!\left(\frac{x - \mu}{\sqrt{2}\sigma}\right)$.
///
/// Equals $S$ for $x \ll \mu$, $S/2$ at $x = \mu$, and $0$ for $x \gg \mu$.
#[derive(Debug, Clone)]
pub struct ErfcStep {
    prefix: String,
}

impl ErfcStep {
    /// Create a new [`ErfcStep`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the step height $S$ (linear parameter).
    pub fn step(&self) -> ParamId {
        self.param_id("step")
    }

    /// Parameter handle for the step midpoint $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the Gaussian transition width $\sigma > 0$.
    pub fn sigma(&self) -> ParamId {
        self.param_id("sigma")
    }
}

impl Component<f64> for ErfcStep {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "ErfcStep"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &ERFC_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if let Some((step, center, sigma)) = step_guess_vals(x, y) {
            drop(params.set(self.step(), step));
            drop(params.set(self.center(), center));
            drop(params.set(self.sigma(), sigma));
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (s, mu, inv_s2_sig) = (p[0], p[1], 1.0 / (SQRT_2 * p[2]));
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = 0.5 * s * special::erfc((xi - mu) * inv_s2_sig);
        }
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        p: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        let m = x.len();
        let (s, mu, sig) = (p[0], p[1], p[2]);
        let inv_s2_sig = 1.0 / (SQRT_2 * sig);
        let (col_s, rest) = jac_col_major.split_at_mut(m);
        let (col_mu, col_sig) = rest.split_at_mut(m);

        for i in 0..m {
            let z = (x[i] - mu) * inv_s2_sig;
            let half_erfc = 0.5 * special::erfc(z);
            out[i] = s * half_erfc;
            col_s[i] = half_erfc;
            let df_dz = -0.5 * s * FRAC_2_SQRT_PI * (-z * z).exp();
            col_mu[i] = df_dz * (-inv_s2_sig);
            col_sig[i] = df_dz * (-z / sig);
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (s, mu, sig) = (local_jets[0], local_jets[1], local_jets[2]);
        let half = Jet2::constant(0.5);
        let s2 = Jet2::constant(SQRT_2);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (Jet2::constant(xi) - mu) / (s2 * sig);
            *oi = half * s * z.erfc();
        }
        true
    }
}

impl_model_ops!(ErfcStep);

// ===========================================================================
// LogisticStep (two-branch overflow-free across f64, Jacobian, and Jet2)
// ===========================================================================

const LOGISTIC_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("step", 0.0, ParamLinearity::Linear),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("width", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

#[inline]
fn neg_sigmoid(z: f64) -> f64 {
    // 1 / (1 + exp(z)) without overflow for any z in (-inf, +inf)
    if z >= 0.0 {
        let e = (-z).exp();
        e / (1.0 + e)
    } else {
        1.0 / (1.0 + z.exp())
    }
}

/// Smooth logistic step: $f(x) = \frac{S}{1 + \exp((x - \mu)/w)}$
/// (equals $S$ for $x \ll \mu$, $0$ for $x \gg \mu$).
#[derive(Debug, Clone)]
pub struct LogisticStep {
    prefix: String,
}

impl LogisticStep {
    /// Create a new [`LogisticStep`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the step height $S$ (linear parameter).
    pub fn step(&self) -> ParamId {
        self.param_id("step")
    }

    /// Parameter handle for the step midpoint $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the logistic transition scale $w > 0$.
    pub fn width(&self) -> ParamId {
        self.param_id("width")
    }
}

impl Component<f64> for LogisticStep {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "LogisticStep"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &LOGISTIC_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if let Some((step, center, width)) = step_guess_vals(x, y) {
            drop(params.set(self.step(), step));
            drop(params.set(self.center(), center));
            drop(params.set(self.width(), width));
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (s, mu, inv_w) = (p[0], p[1], 1.0 / p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = s * neg_sigmoid((xi - mu) * inv_w);
        }
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        p: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        let m = x.len();
        let (s, mu, w) = (p[0], p[1], p[2]);
        let inv_w = 1.0 / w;
        let (col_s, rest) = jac_col_major.split_at_mut(m);
        let (col_mu, col_w) = rest.split_at_mut(m);
        for i in 0..m {
            let z = (x[i] - mu) * inv_w;
            let sig = neg_sigmoid(z);
            let dsig_dz = -sig * (1.0 - sig);
            out[i] = s * sig;
            col_s[i] = sig;
            col_mu[i] = s * dsig_dz * (-inv_w);
            col_w[i] = if z.is_finite() && dsig_dz != 0.0 {
                s * dsig_dz * (-z * inv_w)
            } else {
                0.0
            };
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (s, mu, w) = (local_jets[0], local_jets[1], local_jets[2]);
        let one = Jet2::constant(1.0);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (Jet2::constant(xi) - mu) / w;
            let sig = if z.val >= 0.0 {
                let e = (-z).exp();
                e / (one + e)
            } else {
                one / (one + z.exp())
            };
            *oi = s * sig;
        }
        true
    }
}

impl_model_ops!(LogisticStep);
