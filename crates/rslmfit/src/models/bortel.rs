//! Overflow-free Bortel (Exponentially Modified Gaussian / low-energy skewed
//! Gaussian) peak component:
//!
//! $$f(x) = \frac{A}{2\tau} \exp\!\left(-\frac{(x-\mu)^2}{2\sigma^2}\right) \operatorname{erfcx}\!\left(\frac{x-\mu}{\sqrt{2}\sigma} + \frac{\sigma}{\sqrt{2}\tau}\right)$$
//!
//! Parameterized by total peak `area` ($A$, linear), Gaussian `center` ($\mu$),
//! Gaussian `sigma` ($\sigma$), and low-energy exponential tail constant `tau` ($\tau$).
//! Uses $\operatorname{erfcx}(z)$ for $z \ge 0$ and $\operatorname{erfc}(z)$ for
//! $z < 0$ so evaluation and derivatives never overflow even as $\tau \to 0^+$.

use std::f64::consts::SQRT_2;

use crate::autodiff::{Dual, Jet2, Scalar};
use crate::component::{Component, DerivedSpec, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{DerivedId, ParamId, Parameters};

const SPECS: [ParamSpec; 4] = [
    ParamSpec::new("area", 100.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("sigma", 1.0, ParamLinearity::Nonlinear).with_min(1e-6),
    ParamSpec::new("tau", 0.5, ParamLinearity::Nonlinear).with_min(1e-6),
];

fn eval_centroid(p: &[f64]) -> f64 {
    p[1] - p[3]
}

const fn grad_centroid(_p: &[f64], g: &mut [f64]) {
    g[0] = 0.0;
    g[1] = 1.0;
    g[2] = 0.0;
    g[3] = -1.0;
}

fn eval_sigma_total(p: &[f64]) -> f64 {
    p[2].hypot(p[3])
}

fn grad_sigma_total(p: &[f64], g: &mut [f64]) {
    let st = p[2].hypot(p[3]).max(1e-15);
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = p[2] / st;
    g[3] = p[3] / st;
}

const DERIVED: [DerivedSpec; 2] = [
    DerivedSpec {
        name: "centroid",
        eval: eval_centroid,
        grad: grad_centroid,
    },
    DerivedSpec {
        name: "sigma_total",
        eval: eval_sigma_total,
        grad: grad_sigma_total,
    },
];

#[inline]
fn eval_bortel_scalar<S: Scalar>(x: f64, area: S, mu: S, sig: S, tau: S) -> S {
    let d = S::constant(x) - mu;
    let inv_s2_sig = S::constant(1.0 / SQRT_2) / sig;
    let z = d * inv_s2_sig + sig / (S::constant(SQRT_2) * tau);
    let pre = area / (S::constant(2.0) * tau);

    if z.value() >= 0.0 {
        let g = (S::constant(-0.5) * (d / sig) * (d / sig)).exp();
        pre * g * z.erfcx()
    } else {
        let u = d / tau + (sig * sig) / (S::constant(2.0) * tau * tau);
        pre * u.exp() * z.erfc()
    }
}

/// Low-energy skewed Gaussian (Bortel / EMG) peak component.
#[derive(Debug, Clone)]
pub struct Bortel {
    prefix: String,
}

impl Bortel {
    /// Create a new [`Bortel`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the peak area $A$ (linear parameter).
    pub fn area(&self) -> ParamId {
        self.param_id("area")
    }

    /// Parameter handle for the Gaussian peak center $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the Gaussian width $\sigma > 0$.
    pub fn sigma(&self) -> ParamId {
        self.param_id("sigma")
    }

    /// Parameter handle for the low-energy exponential tail decay constant $\tau > 0$.
    pub fn tau(&self) -> ParamId {
        self.param_id("tau")
    }

    /// Derived quantity handle for the distribution centroid $\mu - \tau$.
    pub fn centroid(&self) -> DerivedId {
        self.derived_id("centroid")
    }

    /// Derived quantity handle for the total standard deviation $\sqrt{\sigma^2 + \tau^2}$.
    pub fn sigma_total(&self) -> DerivedId {
        self.derived_id("sigma_total")
    }
}

impl Component<f64> for Bortel {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Bortel"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &DERIVED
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
        let sigma = (span / 8.0).max(1e-4);
        let tau = (0.35 * sigma).max(1e-4);
        let area = ((max_y - min_y).max(1e-6) * std::f64::consts::TAU.sqrt() * sigma).max(1e-6);

        drop(params.set(self.area(), area));
        drop(params.set(self.center(), x[max_idx]));
        drop(params.set(self.sigma(), sigma));
        drop(params.set(self.tau(), tau));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = eval_bortel_scalar(xi, p[0], p[1], p[2], p[3]);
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
                    let res = eval_bortel_scalar(xi, dp[0], dp[1], dp[2], dp[3]);
                    *oi = res.re;
                    *ji = res.eps;
                }
            } else {
                for (&xi, ji) in x.iter().zip(col.iter_mut()) {
                    *ji = eval_bortel_scalar(xi, dp[0], dp[1], dp[2], dp[3]).eps;
                }
            }
            dp[j].eps = 0.0;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, mu, sig, tau) = (local_jets[0], local_jets[1], local_jets[2], local_jets[3]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = eval_bortel_scalar(xi, a, mu, sig, tau);
        }
        true
    }
}

impl_model_ops!(Bortel);
