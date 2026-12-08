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
    /// Create a new [`Gaussian`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the peak amplitude $A$ (linear parameter).
    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

    /// Parameter handle for the peak center $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the Gaussian standard deviation $\sigma > 0$.
    pub fn sigma(&self) -> ParamId {
        self.param_id("sigma")
    }

    /// Derived quantity handle for the full width at half maximum $\text{FWHM} = 2\sqrt{2\ln 2}\,\sigma$.
    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }

    /// Derived quantity handle for the integrated peak area $A\sigma\sqrt{2\pi}$.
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

// ===========================================================================
// SplitGaussian: asymmetric two-sided Gaussian (sigma_left, sigma_right)
// ===========================================================================

const SPLIT_SPECS: [ParamSpec; 4] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("sigma_left", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
    ParamSpec::new("sigma_right", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

fn eval_split_fwhm(p: &[f64]) -> f64 {
    0.5 * FWHM_PER_SIGMA * (p[2] + p[3])
}

const fn grad_split_fwhm(_p: &[f64], g: &mut [f64]) {
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = 0.5 * FWHM_PER_SIGMA;
    g[3] = 0.5 * FWHM_PER_SIGMA;
}

fn eval_split_area(p: &[f64]) -> f64 {
    0.5 * TAU.sqrt() * p[0] * (p[2] + p[3])
}

fn grad_split_area(p: &[f64], g: &mut [f64]) {
    let half_s2pi = 0.5 * TAU.sqrt();
    g[0] = half_s2pi * (p[2] + p[3]);
    g[1] = 0.0;
    g[2] = half_s2pi * p[0];
    g[3] = half_s2pi * p[0];
}

const SPLIT_DERIVED: [DerivedSpec; 2] = [
    DerivedSpec {
        name: "fwhm",
        eval: eval_split_fwhm,
        grad: grad_split_fwhm,
    },
    DerivedSpec {
        name: "area",
        eval: eval_split_area,
        grad: grad_split_area,
    },
];

/// Asymmetric split-width Gaussian peak:
/// uses `sigma_left` for $x < \mu$ and `sigma_right` for $x \ge \mu$ ($C^1$ continuous at $x = \mu$).
#[derive(Debug, Clone)]
pub struct SplitGaussian {
    prefix: String,
}

impl SplitGaussian {
    /// Create a new [`SplitGaussian`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the peak amplitude $A$ (linear parameter).
    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

    /// Parameter handle for the peak center $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the left-wing ($x < \mu$) standard deviation $\sigma_L > 0$.
    pub fn sigma_left(&self) -> ParamId {
        self.param_id("sigma_left")
    }

    /// Parameter handle for the right-wing ($x \ge \mu$) standard deviation $\sigma_R > 0$.
    pub fn sigma_right(&self) -> ParamId {
        self.param_id("sigma_right")
    }

    /// Derived quantity handle for the full width at half maximum $\sqrt{2\ln 2}\,(\sigma_L + \sigma_R)$.
    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }

    /// Derived quantity handle for the integrated peak area $A\sqrt{\pi/2}\,(\sigma_L + \sigma_R)$.
    pub fn area(&self) -> DerivedId {
        self.derived_id("area")
    }
}

impl Component<f64> for SplitGaussian {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "SplitGaussian"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &SPLIT_SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &SPLIT_DERIVED
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if x.len() < 2 || x.len() != y.len() {
            return;
        }
        let (max_idx, &max_y) = y
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap_or((0, &1.0));
        let min_y = y.iter().copied().fold(f64::INFINITY, f64::min);
        let span = (x[x.len() - 1] - x[0]).abs().max(1e-6);
        let s = (span / 6.0).max(1e-4);
        drop(params.set(self.amplitude(), (max_y - min_y).max(1e-6)));
        drop(params.set(self.center(), x[max_idx]));
        drop(params.set(self.sigma_left(), s));
        drop(params.set(self.sigma_right(), s));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, mu, inv_sl, inv_sr) = (p[0], p[1], 1.0 / p[2], 1.0 / p[3]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let inv_s = if xi < mu { inv_sl } else { inv_sr };
            let z = (xi - mu) * inv_s;
            *oi = a * (-0.5 * z * z).exp();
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
        let (a, mu, inv_sl, inv_sr) = (p[0], p[1], 1.0 / p[2], 1.0 / p[3]);
        let (col_a, r1) = jac_col_major.split_at_mut(m);
        let (col_mu, r2) = r1.split_at_mut(m);
        let (col_sl, col_sr) = r2.split_at_mut(m);
        for i in 0..m {
            let left = x[i] < mu;
            let inv_s = if left { inv_sl } else { inv_sr };
            let z = (x[i] - mu) * inv_s;
            let e = (-0.5 * z * z).exp();
            let f = a * e;
            out[i] = f;
            col_a[i] = e;
            col_mu[i] = f * z * inv_s;
            let ds = f * z * z * inv_s;
            if left {
                col_sl[i] = ds;
                col_sr[i] = 0.0;
            } else {
                col_sl[i] = 0.0;
                col_sr[i] = ds;
            }
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, mu, sl, sr) = (local_jets[0], local_jets[1], local_jets[2], local_jets[3]);
        let neg_half = Jet2::constant(-0.5);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let sig = if xi < mu.val { sl } else { sr };
            let z = (Jet2::constant(xi) - mu) / sig;
            *oi = a * (neg_half * z * z).exp();
        }
        true
    }
}

impl_model_ops!(SplitGaussian);
