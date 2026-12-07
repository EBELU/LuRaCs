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
use crate::params::ParamId;
use crate::special;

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
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn step(&self) -> ParamId {
        self.param_id("step")
    }

    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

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
            // d/dz [0.5 * s * erfc(z)] = -0.5 * s * (2/sqrt(pi)) * exp(-z^2)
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
// LogisticStep
// ===========================================================================

const LOGISTIC_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("step", 0.0, ParamLinearity::Linear),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("width", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

/// Smooth logistic step: $f(x) = \frac{S}{1 + \exp((x - \mu)/w)}$
/// (equals $S$ for $x \ll \mu$, $0$ for $x \gg \mu$).
#[derive(Debug, Clone)]
pub struct LogisticStep {
    prefix: String,
}

impl LogisticStep {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn step(&self) -> ParamId {
        self.param_id("step")
    }

    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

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

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (s, mu, inv_w) = (p[0], p[1], 1.0 / p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = ((xi - mu) * inv_w).clamp(-40.0, 40.0);
            *oi = s / (1.0 + z.exp());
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
            let z = ((x[i] - mu) * inv_w).clamp(-40.0, 40.0);
            let sig = 1.0 / (1.0 + z.exp());
            let dsig_dz = -sig * (1.0 - sig);
            out[i] = s * sig;
            col_s[i] = sig;
            col_mu[i] = s * dsig_dz * (-inv_w);
            col_w[i] = s * dsig_dz * (-z * inv_w);
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (s, mu, w) = (local_jets[0], local_jets[1], local_jets[2]);
        let one = Jet2::constant(1.0);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (Jet2::constant(xi) - mu) / w;
            *oi = s / (one + z.exp());
        }
        true
    }
}

impl_model_ops!(LogisticStep);
