//! Polynomial baseline components: [`Constant`], [`Linear`], [`Quadratic`],
//! and centered general [`Polynomial`].

use crate::autodiff::Jet2;
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{ParamId, Parameters};

// ===========================================================================
// Constant: f(x) = c0
// ===========================================================================

const CONST_SPECS: [ParamSpec; 1] = [ParamSpec::new("c0", 0.0, ParamLinearity::Linear)];

/// Constant baseline $f(x) = c_0$.
#[derive(Debug, Clone)]
pub struct Constant {
    prefix: String,
}

impl Constant {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn c0(&self) -> ParamId {
        self.param_id("c0")
    }
}

impl Component<f64> for Constant {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Constant"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &CONST_SPECS
    }

    fn guess(&self, _x: &[f64], y: &[f64], params: &mut Parameters) {
        if y.is_empty() {
            return;
        }
        let mean = y.iter().sum::<f64>() / (y.len() as f64);
        drop(params.set(self.c0(), mean));
    }

    fn eval_into(&self, _x: &[f64], p: &[f64], out: &mut [f64]) {
        out.fill(p[0]);
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        p: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        out.fill(p[0]);
        jac_col_major[..x.len()].fill(1.0);
        true
    }

    fn eval_jet2_into(&self, _x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        out.fill(local_jets[0]);
        true
    }
}

impl_model_ops!(Constant);

// ===========================================================================
// Linear: f(x) = slope * x + intercept
// ===========================================================================

const LINEAR_SPECS: [ParamSpec; 2] = [
    ParamSpec::new("slope", 0.0, ParamLinearity::Linear),
    ParamSpec::new("intercept", 0.0, ParamLinearity::Linear),
];

/// 1D linear component $f(x) = \text{slope} \cdot x + \text{intercept}$.
#[derive(Debug, Clone)]
pub struct Linear {
    prefix: String,
}

impl Linear {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn slope(&self) -> ParamId {
        self.param_id("slope")
    }

    pub fn intercept(&self) -> ParamId {
        self.param_id("intercept")
    }
}

impl Component<f64> for Linear {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Linear"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &LINEAR_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let n = x.len();
        if n < 2 || n != y.len() {
            return;
        }
        let nf = n as f64;
        let x_mean = x.iter().sum::<f64>() / nf;
        let y_mean = y.iter().sum::<f64>() / nf;
        let (mut num, mut den) = (0.0_f64, 0.0_f64);
        for (&xi, &yi) in x.iter().zip(y.iter()) {
            let dx = xi - x_mean;
            num = dx.mul_add(yi - y_mean, num);
            den = dx.mul_add(dx, den);
        }
        let slope = if den > 0.0 { num / den } else { 0.0 };
        let intercept = slope.mul_add(-x_mean, y_mean);
        drop(params.set(self.slope(), slope));
        drop(params.set(self.intercept(), intercept));
    }

    fn eval_into(&self, x: &[f64], local_params: &[f64], out: &mut [f64]) {
        let m = local_params[0];
        let b = local_params[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m.mul_add(xi, b);
        }
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        local_params: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        let n = x.len();
        let m = local_params[0];
        let b = local_params[1];
        let (col_m, col_b) = jac_col_major.split_at_mut(n);
        for i in 0..n {
            out[i] = m.mul_add(x[i], b);
            col_m[i] = x[i];
            col_b[i] = 1.0;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let m = local_jets[0];
        let b = local_jets[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m * Jet2::constant(xi) + b;
        }
        true
    }
}

impl_model_ops!(Linear);

// ===========================================================================
// Quadratic: f(x) = c2*(x-x0)^2 + c1*(x-x0) + c0
// ===========================================================================

const QUAD_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("c0", 0.0, ParamLinearity::Linear),
    ParamSpec::new("c1", 0.0, ParamLinearity::Linear),
    ParamSpec::new("c2", 0.0, ParamLinearity::Linear),
];

/// Quadratic polynomial $f(x) = c_0 + c_1(x - x_0) + c_2(x - x_0)^2$.
///
/// Setting `pivot = x_0` (e.g. ROI midpoint) eliminates Vandermonde
/// ill-conditioning at high energies like `2614.5 keV`.
#[derive(Debug, Clone)]
pub struct Quadratic {
    prefix: String,
    pivot: f64,
}

impl Quadratic {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            pivot: 0.0,
        }
    }

    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    pub fn c0(&self) -> ParamId {
        self.param_id("c0")
    }

    pub fn c1(&self) -> ParamId {
        self.param_id("c1")
    }

    pub fn c2(&self) -> ParamId {
        self.param_id("c2")
    }
}

impl Component<f64> for Quadratic {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Quadratic"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &QUAD_SPECS
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (c0, c1, c2) = (p[0], p[1], p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = xi - self.pivot;
            *oi = c2.mul_add(u, c1).mul_add(u, c0);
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
        let (c0, c1, c2) = (p[0], p[1], p[2]);
        let (col0, rest) = jac_col_major.split_at_mut(m);
        let (col1, col2) = rest.split_at_mut(m);
        for i in 0..m {
            let u = x[i] - self.pivot;
            out[i] = c2.mul_add(u, c1).mul_add(u, c0);
            col0[i] = 1.0;
            col1[i] = u;
            col2[i] = u * u;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (c0, c1, c2) = (local_jets[0], local_jets[1], local_jets[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = Jet2::constant(xi - self.pivot);
            *oi = c0 + u * (c1 + u * c2);
        }
        true
    }
}

impl_model_ops!(Quadratic);

// ===========================================================================
// Polynomial: arbitrary degree <= 7 centered polynomial
// ===========================================================================

const POLY_NAMES: [&str; 8] = ["c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7"];

/// General polynomial $f(x) = \sum_{k=0}^{d} c_k (x - x_0)^k$ (degree `0..=7`).
#[derive(Debug, Clone)]
pub struct Polynomial {
    prefix: String,
    pivot: f64,
    specs: Vec<ParamSpec>,
}

impl Polynomial {
    pub fn new(prefix: impl Into<String>, degree: usize) -> Self {
        let deg = degree.min(POLY_NAMES.len() - 1);
        let specs = (0..=deg)
            .map(|k| ParamSpec::new(POLY_NAMES[k], 0.0, ParamLinearity::Linear))
            .collect();
        Self {
            prefix: prefix.into(),
            pivot: 0.0,
            specs,
        }
    }

    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    pub fn coeff(&self, k: usize) -> ParamId {
        self.param_id(POLY_NAMES[k.min(self.specs.len() - 1)])
    }
}

impl Component<f64> for Polynomial {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Polynomial"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &self.specs
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = xi - self.pivot;
            let mut acc = 0.0_f64;
            for &ck in p.iter().rev() {
                acc = acc.mul_add(u, ck);
            }
            *oi = acc;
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
        let n_terms = p.len();
        for i in 0..m {
            let u = x[i] - self.pivot;
            let mut pow = 1.0_f64;
            let mut acc = 0.0_f64;
            for (k, &ck) in p.iter().enumerate() {
                jac_col_major[k * m + i] = pow;
                acc = ck.mul_add(pow, acc);
                if k + 1 < n_terms {
                    pow *= u;
                }
            }
            out[i] = acc;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = Jet2::constant(xi - self.pivot);
            let mut acc = Jet2::constant(0.0);
            for &ck in local_jets.iter().rev() {
                acc = acc * u + ck;
            }
            *oi = acc;
        }
        true
    }
}

impl_model_ops!(Polynomial);
