//! Polynomial & orthogonal Chebyshev baseline components:
//! [`Constant`], [`Linear`], [`Quadratic`], [`Polynomial`], and [`Chebyshev`].

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use nalgebra::{DMatrix, DVector};

use crate::autodiff::Jet2;
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{ParamId, Parameters};

const STATIC_COEFF_NAMES: [&str; 32] = [
    "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13", "c14",
    "c15", "c16", "c17", "c18", "c19", "c20", "c21", "c22", "c23", "c24", "c25", "c26", "c27",
    "c28", "c29", "c30", "c31",
];

/// Return an interned `'static` coefficient name `"c{k}"` for arbitrary polynomial degrees.
pub(crate) fn coeff_name(k: usize) -> &'static str {
    if let Some(&s) = STATIC_COEFF_NAMES.get(k) {
        return s;
    }
    static EXTRA: OnceLock<Mutex<HashMap<usize, &'static str>>> = OnceLock::new();
    let map = EXTRA.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(k)
        .or_insert_with(|| Box::leak(format!("c{k}").into_boxed_str()))
}

/// Solve an unweighted linear least-squares design `A * c = y` via SVD for `.guess()`.
pub(crate) fn ols_svd_solve(a: DMatrix<f64>, y: &[f64]) -> Option<DVector<f64>> {
    let rhs = DVector::from_column_slice(y);
    a.svd(true, true).solve(&rhs, 1e-12).ok()
}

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
    /// Create a new [`Constant`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the constant offset $c_0$ (linear parameter).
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
// Linear: f(x) = slope * (x - pivot) + intercept
// ===========================================================================

const LINEAR_SPECS: [ParamSpec; 2] = [
    ParamSpec::new("slope", 0.0, ParamLinearity::Linear),
    ParamSpec::new("intercept", 0.0, ParamLinearity::Linear),
];

/// 1D linear component $f(x) = \text{slope} \cdot (x - x_0) + \text{intercept}$
/// (default `pivot` $x_0 = 0.0$).
#[derive(Debug, Clone)]
pub struct Linear {
    prefix: String,
    pivot: f64,
}

impl Linear {
    /// Create a new [`Linear`] component with the given parameter `prefix` (pivot $x_0 = 0$).
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            pivot: 0.0,
        }
    }

    /// Set the reference pivot $x_0$ so the model evaluates $\text{slope}\cdot(x - x_0) + \text{intercept}$.
    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    /// Return the configured reference pivot $x_0$.
    pub const fn pivot(&self) -> f64 {
        self.pivot
    }

    /// Parameter handle for the linear slope (linear parameter).
    pub fn slope(&self) -> ParamId {
        self.param_id("slope")
    }

    /// Parameter handle for the value at $x = x_0$ (linear parameter).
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
        let u_mean = x.iter().map(|&xi| xi - self.pivot).sum::<f64>() / nf;
        let y_mean = y.iter().sum::<f64>() / nf;
        let (mut num, mut den) = (0.0_f64, 0.0_f64);
        for (&xi, &yi) in x.iter().zip(y.iter()) {
            let du = (xi - self.pivot) - u_mean;
            num = du.mul_add(yi - y_mean, num);
            den = du.mul_add(du, den);
        }
        let slope = if den > 0.0 { num / den } else { 0.0 };
        let intercept = slope.mul_add(-u_mean, y_mean);
        drop(params.set(self.slope(), slope));
        drop(params.set(self.intercept(), intercept));
    }

    fn eval_into(&self, x: &[f64], local_params: &[f64], out: &mut [f64]) {
        let m = local_params[0];
        let b = local_params[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m.mul_add(xi - self.pivot, b);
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
            let u = x[i] - self.pivot;
            out[i] = m.mul_add(u, b);
            col_m[i] = u;
            col_b[i] = 1.0;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let m = local_jets[0];
        let b = local_jets[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m * Jet2::constant(xi - self.pivot) + b;
        }
        true
    }
}

impl_model_ops!(Linear);

// ===========================================================================
// Quadratic: f(x) = c0 + c1*(x-x0) + c2*(x-x0)^2
// ===========================================================================

const QUAD_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("c0", 0.0, ParamLinearity::Linear),
    ParamSpec::new("c1", 0.0, ParamLinearity::Linear),
    ParamSpec::new("c2", 0.0, ParamLinearity::Linear),
];

/// Quadratic polynomial $f(x) = c_0 + c_1(x - x_0) + c_2(x - x_0)^2$.
#[derive(Debug, Clone)]
pub struct Quadratic {
    prefix: String,
    pivot: f64,
}

impl Quadratic {
    /// Create a new [`Quadratic`] component with the given parameter `prefix` (pivot $x_0 = 0$).
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            pivot: 0.0,
        }
    }

    /// Set the reference pivot $x_0$ so $u = x - x_0$ stays centered near $0$.
    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    /// Parameter handle for the constant term $c_0$ (linear parameter).
    pub fn c0(&self) -> ParamId {
        self.param_id("c0")
    }

    /// Parameter handle for the linear term $c_1$ (linear parameter).
    pub fn c1(&self) -> ParamId {
        self.param_id("c1")
    }

    /// Parameter handle for the quadratic term $c_2$ (linear parameter).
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

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let m = x.len();
        if m < 3 || m != y.len() {
            return;
        }
        let a = DMatrix::from_fn(m, 3, |r, c| (x[r] - self.pivot).powi(c as i32));
        if let Some(c) = ols_svd_solve(a, y) {
            drop(params.set(self.c0(), c[0]));
            drop(params.set(self.c1(), c[1]));
            drop(params.set(self.c2(), c[2]));
        }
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
// Polynomial: arbitrary-degree centered polynomial
// ===========================================================================

/// General polynomial $f(x) = \sum_{k=0}^{d} c_k (x - x_0)^k$ of arbitrary degree $d \ge 0$.
#[derive(Debug, Clone)]
pub struct Polynomial {
    prefix: String,
    pivot: f64,
    specs: Vec<ParamSpec>,
}

impl Polynomial {
    /// Create a new [`Polynomial`] component of the given `degree` (pivot $x_0 = 0$).
    pub fn new(prefix: impl Into<String>, degree: usize) -> Self {
        let specs = (0..=degree)
            .map(|k| ParamSpec::new(coeff_name(k), 0.0, ParamLinearity::Linear))
            .collect();
        Self {
            prefix: prefix.into(),
            pivot: 0.0,
            specs,
        }
    }

    /// Set the reference pivot $x_0$ so $u = x - x_0$ stays centered near $0$.
    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    /// Return the polynomial degree $d$.
    pub const fn degree(&self) -> usize {
        self.specs.len() - 1
    }

    /// Fallibly return the parameter handle for coefficient $c_k$, or `None` if `k > degree`.
    pub fn try_coeff(&self, k: usize) -> Option<ParamId> {
        (k < self.specs.len()).then(|| self.param_id(self.specs[k].name))
    }

    /// Handle for coefficient $c_k$ (`0 <= k <= degree`).
    ///
    /// # Panics
    /// Panics if `k > self.degree()`. Use [`Polynomial::try_coeff`] for fallible access.
    pub fn coeff(&self, k: usize) -> ParamId {
        self.try_coeff(k).unwrap_or_else(|| {
            panic!(
                "Polynomial::coeff({k}) out of bounds for degree {}",
                self.degree()
            )
        })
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

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let m = x.len();
        let n_terms = self.specs.len();
        if m < n_terms || m != y.len() {
            return;
        }
        let a = DMatrix::from_fn(m, n_terms, |r, c| (x[r] - self.pivot).powi(c as i32));
        if let Some(c) = ols_svd_solve(a, y) {
            for k in 0..n_terms {
                drop(params.set(self.coeff(k), c[k]));
            }
        }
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

// ===========================================================================
// Chebyshev: orthogonal 1st-kind Chebyshev polynomial sum_{k=0}^d c_k T_k(u)
// ===========================================================================

/// Orthogonal first-kind Chebyshev series $f(x) = \sum_{k=0}^{d} c_k T_k(u)$
/// where $u = \frac{2x - (x_{\max} + x_{\min})}{x_{\max} - x_{\min}} \in [-1, 1]$.
///
/// Immune to high-degree Vandermonde ill-conditioning across wide energy windows.
#[derive(Debug, Clone)]
pub struct Chebyshev {
    prefix: String,
    x_min: f64,
    x_max: f64,
    specs: Vec<ParamSpec>,
}

impl Chebyshev {
    /// Create a new [`Chebyshev`] series component of the given `degree` on default window `[-1, 1]`.
    pub fn new(prefix: impl Into<String>, degree: usize) -> Self {
        let specs = (0..=degree)
            .map(|k| ParamSpec::new(coeff_name(k), 0.0, ParamLinearity::Linear))
            .collect();
        Self {
            prefix: prefix.into(),
            x_min: -1.0,
            x_max: 1.0,
            specs,
        }
    }

    /// Configure the domain window `[x_min, x_max]` mapped onto `[-1, 1]`.
    pub const fn with_window(mut self, x_min: f64, x_max: f64) -> Self {
        self.x_min = x_min;
        self.x_max = x_max;
        self
    }

    /// Return the Chebyshev series degree $d$.
    pub const fn degree(&self) -> usize {
        self.specs.len() - 1
    }

    /// Fallibly return the parameter handle for Chebyshev coefficient $c_k$, or `None` if `k > degree`.
    pub fn try_coeff(&self, k: usize) -> Option<ParamId> {
        (k < self.specs.len()).then(|| self.param_id(self.specs[k].name))
    }

    /// Handle for Chebyshev coefficient $c_k$ (`0 <= k <= degree`).
    ///
    /// # Panics
    /// Panics if `k > self.degree()`. Use [`Chebyshev::try_coeff`] for fallible access.
    pub fn coeff(&self, k: usize) -> ParamId {
        self.try_coeff(k).unwrap_or_else(|| {
            panic!(
                "Chebyshev::coeff({k}) out of bounds for degree {}",
                self.degree()
            )
        })
    }

    #[inline]
    fn norm_x(&self, x: f64) -> f64 {
        let span = self.x_max - self.x_min;
        if span.abs() > 1e-30 {
            (2.0f64.mul_add(x, -(self.x_max + self.x_min))) / span
        } else {
            0.0
        }
    }
}

impl Component<f64> for Chebyshev {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Chebyshev"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &self.specs
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let m = x.len();
        let n_terms = self.specs.len();
        if m < n_terms || m != y.len() {
            return;
        }
        let mut a = DMatrix::zeros(m, n_terms);
        for i in 0..m {
            let u = self.norm_x(x[i]);
            let mut t_prev = 1.0_f64;
            let mut t_curr = u;
            a[(i, 0)] = 1.0;
            if n_terms > 1 {
                a[(i, 1)] = u;
            }
            for k in 2..n_terms {
                let t_next = (2.0 * u).mul_add(t_curr, -t_prev);
                a[(i, k)] = t_next;
                t_prev = t_curr;
                t_curr = t_next;
            }
        }
        if let Some(c) = ols_svd_solve(a, y) {
            for k in 0..n_terms {
                drop(params.set(self.coeff(k), c[k]));
            }
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let n_terms = p.len();
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = self.norm_x(xi);
            let mut acc = p[0];
            if n_terms > 1 {
                acc = p[1].mul_add(u, acc);
                let mut t_prev = 1.0_f64;
                let mut t_curr = u;
                for &ck in &p[2..] {
                    let t_next = (2.0 * u).mul_add(t_curr, -t_prev);
                    acc = ck.mul_add(t_next, acc);
                    t_prev = t_curr;
                    t_curr = t_next;
                }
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
            let u = self.norm_x(x[i]);
            jac_col_major[i] = 1.0;
            let mut acc = p[0];
            if n_terms > 1 {
                jac_col_major[m + i] = u;
                acc = p[1].mul_add(u, acc);
                let mut t_prev = 1.0_f64;
                let mut t_curr = u;
                for (k, &ck) in p.iter().enumerate().skip(2) {
                    let t_next = (2.0 * u).mul_add(t_curr, -t_prev);
                    jac_col_major[k * m + i] = t_next;
                    acc = ck.mul_add(t_next, acc);
                    t_prev = t_curr;
                    t_curr = t_next;
                }
            }
            out[i] = acc;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let n_terms = local_jets.len();
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = self.norm_x(xi);
            let mut acc = local_jets[0];
            if n_terms > 1 {
                acc += local_jets[1] * Jet2::constant(u);
                let mut t_prev = 1.0_f64;
                let mut t_curr = u;
                for &ck in &local_jets[2..] {
                    let t_next = (2.0 * u).mul_add(t_curr, -t_prev);
                    acc += ck * Jet2::constant(t_next);
                    t_prev = t_curr;
                    t_curr = t_next;
                }
            }
            *oi = acc;
        }
        true
    }
}

impl_model_ops!(Chebyshev);
