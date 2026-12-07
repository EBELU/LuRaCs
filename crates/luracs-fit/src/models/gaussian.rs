//! Symmetric Gaussian peak component:
//! $f(x) = A \exp\!\left(-\frac{(x - \mu)^2}{2\sigma^2}\right)$.

use std::f64::consts::TAU;

use crate::autodiff::{Jet2, Scalar};
use crate::component::{Component, DerivedSpec, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{DerivedId, ParamId, Parameters};

const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3; // 2 * sqrt(2 * ln(2))

const SPECS: [ParamSpec; 3] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("sigma", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

fn eval_fwhm(p: &[f64]) -> f64 {
    FWHM_PER_SIGMA * p[2]
}

const fn grad_fwhm(_p: &[f64], g: &mut [f64]) {
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = FWHM_PER_SIGMA;
}

fn eval_area(p: &[f64]) -> f64 {
    TAU.sqrt() * p[0] * p[2]
}

fn grad_area(p: &[f64], g: &mut [f64]) {
    let s2pi = TAU.sqrt();
    g[0] = s2pi * p[2];
    g[1] = 0.0;
    g[2] = s2pi * p[0];
}

const DERIVED: [DerivedSpec; 2] = [
    DerivedSpec {
        name: "fwhm",
        eval: eval_fwhm,
        grad: grad_fwhm,
    },
    DerivedSpec {
        name: "area",
        eval: eval_area,
        grad: grad_area,
    },
];

/// Symmetric 1D Gaussian peak component parameterized by `(amplitude, center, sigma)`.
#[derive(Debug, Clone)]
pub struct Gaussian {
    prefix: String,
}

impl Gaussian {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    pub fn sigma(&self) -> ParamId {
        self.param_id("sigma")
    }

    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }

    pub fn area(&self) -> DerivedId {
        self.derived_id("area")
    }
}

impl Component<f64> for Gaussian {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Gaussian"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &DERIVED
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if x.is_empty() || x.len() != y.len() {
            return;
        }
        let (max_idx, &max_y) = y
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap_or((0, &1.0));
        let min_y = y.iter().copied().fold(f64::INFINITY, f64::min);
        let amp = (max_y - min_y).max(1e-6);
        let mu = x[max_idx];

        // Estimate sigma from half-maximum crossings around max_idx
        let half = 0.5f64.mul_add(max_y - min_y, min_y);
        let left_x = x[..=max_idx]
            .iter()
            .zip(y[..=max_idx].iter())
            .rev()
            .find(|&(_, &yi)| yi <= half)
            .map_or(x[0], |(&xi, _)| xi);
        let right_x = x[max_idx..]
            .iter()
            .zip(y[max_idx..].iter())
            .find(|&(_, &yi)| yi <= half)
            .map_or(x[x.len() - 1], |(&xi, _)| xi);
        let fwhm = (right_x - left_x).abs();
        let span = (x[x.len() - 1] - x[0]).abs().max(1e-6);
        let sigma = if fwhm > 0.0 {
            fwhm / FWHM_PER_SIGMA
        } else {
            span / 6.0
        }
        .max(1e-6);

        drop(params.set(self.amplitude(), amp));
        drop(params.set(self.center(), mu));
        drop(params.set(self.sigma(), sigma));
    }

    fn eval_into(&self, x: &[f64], local_params: &[f64], out: &mut [f64]) {
        let a = local_params[0];
        let mu = local_params[1];
        let inv_sig = 1.0 / local_params[2];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (xi - mu) * inv_sig;
            *oi = a * (-0.5 * z * z).exp();
        }
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        local_params: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        let m = x.len();
        let a = local_params[0];
        let mu = local_params[1];
        let inv_sig = 1.0 / local_params[2];

        let (col_a, rest) = jac_col_major.split_at_mut(m);
        let (col_mu, col_sig) = rest.split_at_mut(m);

        for i in 0..m {
            let z = (x[i] - mu) * inv_sig;
            let e = (-0.5 * z * z).exp();
            let f = a * e;
            out[i] = f;
            col_a[i] = e;
            col_mu[i] = f * z * inv_sig;
            col_sig[i] = f * z * z * inv_sig;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let a = local_jets[0];
        let mu = local_jets[1];
        let sig = local_jets[2];
        let neg_half = Jet2::constant(-0.5);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (Jet2::constant(xi) - mu) / sig;
            *oi = a * (neg_half * z * z).exp();
        }
        true
    }
}

impl_model_ops!(Gaussian);
