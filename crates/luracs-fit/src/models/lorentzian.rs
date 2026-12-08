//! Lorentzian (Cauchy–Breit–Wigner) and Pseudo-Voigt peak components
//! (useful for X-ray / fluorescence lines and natural-width-broadened transitions).

use std::f64::consts::{LN_2, PI};

use crate::autodiff::{Dual, Jet2, Scalar};
use crate::component::{Component, DerivedSpec, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{DerivedId, ParamId, Parameters};

const LORENTZ_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("gamma", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
];

fn eval_lorentz_fwhm(p: &[f64]) -> f64 {
    2.0 * p[2]
}
const fn grad_lorentz_fwhm(_p: &[f64], g: &mut [f64]) {
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = 2.0;
}
fn eval_lorentz_area(p: &[f64]) -> f64 {
    PI * p[0] * p[2]
}
fn grad_lorentz_area(p: &[f64], g: &mut [f64]) {
    g[0] = PI * p[2];
    g[1] = 0.0;
    g[2] = PI * p[0];
}

const LORENTZ_DERIVED: [DerivedSpec; 2] = [
    DerivedSpec {
        name: "fwhm",
        eval: eval_lorentz_fwhm,
        grad: grad_lorentz_fwhm,
    },
    DerivedSpec {
        name: "area",
        eval: eval_lorentz_area,
        grad: grad_lorentz_area,
    },
];

/// Lorentzian peak: $f(x) = \frac{A}{1 + ((x - \mu)/\gamma)^2}$.
#[derive(Debug, Clone)]
pub struct Lorentzian {
    prefix: String,
}

impl Lorentzian {
    /// Create a new [`Lorentzian`] component with the given parameter `prefix`.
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

    /// Parameter handle for the half-width at half-maximum $\gamma > 0$.
    pub fn gamma(&self) -> ParamId {
        self.param_id("gamma")
    }

    /// Derived quantity handle for the full width at half maximum $\text{FWHM} = 2\gamma$.
    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }

    /// Derived quantity handle for the integrated peak area $\pi A \gamma$.
    pub fn area(&self) -> DerivedId {
        self.derived_id("area")
    }
}

impl Component<f64> for Lorentzian {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Lorentzian"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &LORENTZ_SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &LORENTZ_DERIVED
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
        drop(params.set(self.amplitude(), (max_y - min_y).max(1e-6)));
        drop(params.set(self.center(), x[max_idx]));
        drop(params.set(self.gamma(), (span / 8.0).max(1e-4)));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, mu, inv_g) = (p[0], p[1], 1.0 / p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (xi - mu) * inv_g;
            *oi = a / z.mul_add(z, 1.0);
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
        let (a, mu, inv_g) = (p[0], p[1], 1.0 / p[2]);
        let (col_a, rest) = jac_col_major.split_at_mut(m);
        let (col_mu, col_g) = rest.split_at_mut(m);
        for i in 0..m {
            let z = (x[i] - mu) * inv_g;
            let inv_d = 1.0 / z.mul_add(z, 1.0);
            let f = a * inv_d;
            out[i] = f;
            col_a[i] = inv_d;
            let common = 2.0 * f * inv_d * z * inv_g;
            col_mu[i] = common;
            col_g[i] = common * z;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, mu, g) = (local_jets[0], local_jets[1], local_jets[2]);
        let one = Jet2::constant(1.0);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let z = (Jet2::constant(xi) - mu) / g;
            *oi = a / (one + z * z);
        }
        true
    }
}

impl_model_ops!(Lorentzian);

// ===========================================================================
// PseudoVoigt: linear blend of Gaussian and Lorentzian sharing HWHM
// ===========================================================================

const PVOIGT_SPECS: [ParamSpec; 4] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("hwhm", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
    ParamSpec::new("fraction", 0.5, ParamLinearity::Nonlinear).with_bounds(0.0, 1.0),
];

fn eval_pvoigt_fwhm(p: &[f64]) -> f64 {
    2.0 * p[2]
}

const fn grad_pvoigt_fwhm(_p: &[f64], g: &mut [f64]) {
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = 2.0;
    g[3] = 0.0;
}

fn pvoigt_shape_factor(eta: f64) -> f64 {
    let g_fac = (PI / LN_2).sqrt();
    eta.mul_add(PI, (1.0 - eta) * g_fac)
}

fn eval_pvoigt_area(p: &[f64]) -> f64 {
    p[0] * p[2] * pvoigt_shape_factor(p[3])
}

fn grad_pvoigt_area(p: &[f64], g: &mut [f64]) {
    let (a, w, eta) = (p[0], p[2], p[3]);
    let fac = pvoigt_shape_factor(eta);
    let g_fac = (PI / LN_2).sqrt();
    g[0] = w * fac;
    g[1] = 0.0;
    g[2] = a * fac;
    g[3] = a * w * (PI - g_fac);
}

const PVOIGT_DERIVED: [DerivedSpec; 2] = [
    DerivedSpec {
        name: "fwhm",
        eval: eval_pvoigt_fwhm,
        grad: grad_pvoigt_fwhm,
    },
    DerivedSpec {
        name: "area",
        eval: eval_pvoigt_area,
        grad: grad_pvoigt_area,
    },
];

#[inline]
fn eval_pvoigt_scalar<S: Scalar>(x: f64, a: S, mu: S, hwhm: S, eta: S) -> S {
    let z = (S::constant(x) - mu) / hwhm;
    let z2 = z * z;
    let g = (S::constant(-LN_2) * z2).exp();
    let l = S::constant(1.0) / (S::constant(1.0) + z2);
    a * (eta * l + (S::constant(1.0) - eta) * g)
}

/// Pseudo-Voigt peak: $f(x) = A\left[\eta L(x; \mu, w) + (1 - \eta) G(x; \mu, w)\right]$
/// where $w$ is the shared half-width at half-maximum (`hwhm`).
#[derive(Debug, Clone)]
pub struct PseudoVoigt {
    prefix: String,
}

impl PseudoVoigt {
    /// Create a new [`PseudoVoigt`] component with the given parameter `prefix`.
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

    /// Parameter handle for the shared half-width at half-maximum $\gamma > 0$.
    pub fn hwhm(&self) -> ParamId {
        self.param_id("hwhm")
    }

    /// Parameter handle for the Lorentzian mixing fraction $\eta \in [0, 1]$ (`0` = pure Gaussian, `1` = pure Lorentzian).
    pub fn fraction(&self) -> ParamId {
        self.param_id("fraction")
    }

    /// Derived quantity handle for the full width at half maximum $\text{FWHM} = 2\gamma$.
    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }

    /// Derived quantity handle for the integrated peak area.
    pub fn area(&self) -> DerivedId {
        self.derived_id("area")
    }
}

impl Component<f64> for PseudoVoigt {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "PseudoVoigt"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &PVOIGT_SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &PVOIGT_DERIVED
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
        drop(params.set(self.amplitude(), (max_y - min_y).max(1e-6)));
        drop(params.set(self.center(), x[max_idx]));
        drop(params.set(self.hwhm(), (span / 8.0).max(1e-4)));
        drop(params.set(self.fraction(), 0.5));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = eval_pvoigt_scalar(xi, p[0], p[1], p[2], p[3]);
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
        let mut dp = [
            Dual::constant(p[0]),
            Dual::constant(p[1]),
            Dual::constant(p[2]),
            Dual::constant(p[3]),
        ];
        for j in 0..4 {
            dp[j].eps = 1.0;
            let col = &mut jac_col_major[j * m..(j + 1) * m];
            if j == 0 {
                for ((&xi, oi), ji) in x.iter().zip(out.iter_mut()).zip(col.iter_mut()) {
                    let res = eval_pvoigt_scalar(xi, dp[0], dp[1], dp[2], dp[3]);
                    *oi = res.re;
                    *ji = res.eps;
                }
            } else {
                for (&xi, ji) in x.iter().zip(col.iter_mut()) {
                    *ji = eval_pvoigt_scalar(xi, dp[0], dp[1], dp[2], dp[3]).eps;
                }
            }
            dp[j].eps = 0.0;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, mu, w, eta) = (local_jets[0], local_jets[1], local_jets[2], local_jets[3]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = eval_pvoigt_scalar(xi, a, mu, w, eta);
        }
        true
    }
}

impl_model_ops!(PseudoVoigt);
