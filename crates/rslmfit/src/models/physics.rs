//! General physics & detector calibration curve models:
//! - [`Exponential`]: $A \exp(-k x)$ (attenuation & decay)
//! - [`BiExponential`]: $A_1 \exp(-k_1 x) + A_2 \exp(-k_2 x)$ (two-component decay)
//! - [`PowerLaw`]: $A \, x^{\alpha}$
//! - [`LogPolynomial`]: $\exp\!\left(\sum_{k=0}^d c_k (\ln(x / x_0))^k\right)$ (detector efficiency)
//! - [`ResolutionCurve`]: $\sqrt{a + b x + c x^2}$ (general detector FWHM/resolution)

use nalgebra::DMatrix;

use crate::autodiff::{Jet2, Scalar};
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::models::polynomial::{coeff_name, ols_svd_solve};
use crate::params::{ParamId, Parameters};

// ===========================================================================
// Exponential: f(x) = amplitude * exp(-decay * x)
// ===========================================================================

const EXP_SPECS: [ParamSpec; 2] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear),
    ParamSpec::new("decay", 0.01, ParamLinearity::Nonlinear),
];

/// Exponential model $f(x) = A \exp(-k x)$.
#[derive(Debug, Clone)]
pub struct Exponential {
    prefix: String,
}

impl Exponential {
    /// Create a new [`Exponential`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the amplitude $A$ (linear parameter).
    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

    /// Parameter handle for the decay constant $k$ in $A \exp(-k x)$.
    pub fn decay(&self) -> ParamId {
        self.param_id("decay")
    }
}

impl Component<f64> for Exponential {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Exponential"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &EXP_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if x.len() < 2 || x.len() != y.len() {
            return;
        }
        let pos: Vec<(f64, f64)> = x
            .iter()
            .zip(y.iter())
            .filter(|&(_, &yi)| yi > 0.0)
            .map(|(&xi, &yi)| (xi, yi.ln()))
            .collect();
        if pos.len() < 2 {
            return;
        }
        let a = DMatrix::from_fn(pos.len(), 2, |r, c| if c == 0 { 1.0 } else { -pos[r].0 });
        let ly: Vec<f64> = pos.iter().map(|p| p.1).collect();
        if let Some(c) = ols_svd_solve(a, &ly) {
            drop(params.set(self.amplitude(), c[0].exp()));
            drop(params.set(self.decay(), c[1]));
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, k) = (p[0], p[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = a * (-k * xi).exp();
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
        let (a, k) = (p[0], p[1]);
        let (col_a, col_k) = jac_col_major.split_at_mut(m);
        for i in 0..m {
            let e = (-k * x[i]).exp();
            let f = a * e;
            out[i] = f;
            col_a[i] = e;
            col_k[i] = -x[i] * f;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, k) = (local_jets[0], local_jets[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = a * (-k * Jet2::constant(xi)).exp();
        }
        true
    }
}

impl_model_ops!(Exponential);

// ===========================================================================
// BiExponential: f(x) = a1 * exp(-k1 * x) + a2 * exp(-k2 * x)
// ===========================================================================

const BIEXP_SPECS: [ParamSpec; 4] = [
    ParamSpec::new("amplitude_1", 1.0, ParamLinearity::Linear),
    ParamSpec::new("decay_1", 0.1, ParamLinearity::Nonlinear).with_min(0.0),
    ParamSpec::new("amplitude_2", 0.5, ParamLinearity::Linear),
    ParamSpec::new("decay_2", 0.01, ParamLinearity::Nonlinear).with_min(0.0),
];

/// Two-component exponential decay $f(x) = A_1 \exp(-k_1 x) + A_2 \exp(-k_2 x)$.
#[derive(Debug, Clone)]
pub struct BiExponential {
    prefix: String,
}

impl BiExponential {
    /// Create a new [`BiExponential`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the first component amplitude $A_1$ (linear parameter).
    pub fn amplitude_1(&self) -> ParamId {
        self.param_id("amplitude_1")
    }

    /// Parameter handle for the first component decay constant $k_1 \ge 0$.
    pub fn decay_1(&self) -> ParamId {
        self.param_id("decay_1")
    }

    /// Parameter handle for the second component amplitude $A_2$ (linear parameter).
    pub fn amplitude_2(&self) -> ParamId {
        self.param_id("amplitude_2")
    }

    /// Parameter handle for the second component decay constant $k_2 \ge 0$.
    pub fn decay_2(&self) -> ParamId {
        self.param_id("decay_2")
    }
}

impl Component<f64> for BiExponential {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "BiExponential"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &BIEXP_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if x.len() < 4 || x.len() != y.len() {
            return;
        }
        let max_y = y.iter().copied().fold(1.0_f64, f64::max).max(1e-6);
        let span = (x[x.len() - 1] - x[0]).abs().max(1.0);
        drop(params.set(self.amplitude_1(), 0.65 * max_y));
        drop(params.set(self.decay_1(), 4.0 / span));
        drop(params.set(self.amplitude_2(), 0.35 * max_y));
        drop(params.set(self.decay_2(), 0.8 / span));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a1, k1, a2, k2) = (p[0], p[1], p[2], p[3]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = a1.mul_add((-k1 * xi).exp(), a2 * (-k2 * xi).exp());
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
        let (a1, k1, a2, k2) = (p[0], p[1], p[2], p[3]);
        let (col_a1, r1) = jac_col_major.split_at_mut(m);
        let (col_k1, r2) = r1.split_at_mut(m);
        let (col_a2, col_k2) = r2.split_at_mut(m);
        for i in 0..m {
            let xi = x[i];
            let e1 = (-k1 * xi).exp();
            let e2 = (-k2 * xi).exp();
            let f1 = a1 * e1;
            let f2 = a2 * e2;
            out[i] = f1 + f2;
            col_a1[i] = e1;
            col_k1[i] = -xi * f1;
            col_a2[i] = e2;
            col_k2[i] = -xi * f2;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a1, k1, a2, k2) = (local_jets[0], local_jets[1], local_jets[2], local_jets[3]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let xj = Jet2::constant(xi);
            *oi = a1 * (-k1 * xj).exp() + a2 * (-k2 * xj).exp();
        }
        true
    }
}

impl_model_ops!(BiExponential);

// ===========================================================================
// PowerLaw: f(x) = amplitude * x^exponent
// ===========================================================================

const POW_SPECS: [ParamSpec; 2] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear),
    ParamSpec::new("exponent", -0.5, ParamLinearity::Nonlinear),
];

/// Power-law model $f(x) = A \, x^{\alpha}$ for $x > 0$ (includes $k / \sqrt{E}$ when $\alpha = -0.5$).
#[derive(Debug, Clone)]
pub struct PowerLaw {
    prefix: String,
}

impl PowerLaw {
    /// Create a new [`PowerLaw`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the leading amplitude $A$ (linear parameter).
    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

    /// Parameter handle for the power exponent $\alpha$ in $A x^{\alpha}$.
    pub fn exponent(&self) -> ParamId {
        self.param_id("exponent")
    }
}

impl Component<f64> for PowerLaw {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "PowerLaw"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &POW_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        if x.len() < 2 || x.len() != y.len() {
            return;
        }
        let pos: Vec<(f64, f64)> = x
            .iter()
            .zip(y.iter())
            .filter(|&(&xi, &yi)| xi > 0.0 && yi > 0.0)
            .map(|(&xi, &yi)| (xi.ln(), yi.ln()))
            .collect();
        if pos.len() < 2 {
            return;
        }
        let a = DMatrix::from_fn(pos.len(), 2, |r, c| if c == 0 { 1.0 } else { pos[r].0 });
        let ly: Vec<f64> = pos.iter().map(|p| p.1).collect();
        if let Some(c) = ols_svd_solve(a, &ly) {
            drop(params.set(self.amplitude(), c[0].exp()));
            drop(params.set(self.exponent(), c[1]));
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, alpha) = (p[0], p[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = if xi < 0.0 {
                f64::NAN
            } else if xi == 0.0 {
                if alpha > 0.0 {
                    0.0
                } else if alpha == 0.0 {
                    a
                } else {
                    f64::NAN
                }
            } else {
                a * xi.powf(alpha)
            };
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
        let (a, alpha) = (p[0], p[1]);
        let (col_a, col_alpha) = jac_col_major.split_at_mut(m);
        for i in 0..m {
            let xi = x[i];
            if xi < 0.0 {
                out[i] = f64::NAN;
                col_a[i] = f64::NAN;
                col_alpha[i] = f64::NAN;
            } else if xi == 0.0 {
                if alpha > 0.0 {
                    out[i] = 0.0;
                    col_a[i] = 0.0;
                    col_alpha[i] = 0.0;
                } else if alpha == 0.0 {
                    out[i] = a;
                    col_a[i] = 1.0;
                    col_alpha[i] = f64::NAN;
                } else {
                    out[i] = f64::NAN;
                    col_a[i] = f64::NAN;
                    col_alpha[i] = f64::NAN;
                }
            } else {
                let xp = xi.powf(alpha);
                let f = a * xp;
                out[i] = f;
                col_a[i] = xp;
                col_alpha[i] = f * xi.ln();
            }
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, alpha) = (local_jets[0], local_jets[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            if xi < 0.0 {
                *oi = Jet2::constant(f64::NAN);
            } else if xi == 0.0 {
                *oi = if alpha.val > 0.0 {
                    Jet2::constant(0.0)
                } else {
                    Jet2::constant(f64::NAN)
                };
            } else {
                let lnx = Jet2::constant(xi.ln());
                *oi = a * (alpha * lnx).exp();
            }
        }
        true
    }
}

impl_model_ops!(PowerLaw);

// ===========================================================================
// LogPolynomial: exp(sum_{k=0}^d c_k * (ln(x / pivot))^k) — efficiency curve
// ===========================================================================

/// Log-polynomial efficiency model $f(x) = \exp\!\left(\sum_{k=0}^{d} c_k (\ln(x / x_0))^k\right)$
/// of arbitrary degree $d \ge 0$ (default `pivot` $x_0 = 1.0$).
#[derive(Debug, Clone)]
pub struct LogPolynomial {
    prefix: String,
    pivot: f64,
    specs: Vec<ParamSpec>,
}

impl LogPolynomial {
    /// Create a new [`LogPolynomial`] component of the given `degree` (default pivot $x_0 = 1.0$).
    pub fn new(prefix: impl Into<String>, degree: usize) -> Self {
        let specs = (0..=degree)
            .map(|k| ParamSpec::new(coeff_name(k), 0.0, ParamLinearity::Nonlinear))
            .collect();
        Self {
            prefix: prefix.into(),
            pivot: 1.0,
            specs,
        }
    }

    /// Set energy reference pivot $x_0 > 0$ so $u = \ln(x / x_0)$ stays centered near $0$.
    pub const fn with_pivot(mut self, pivot: f64) -> Self {
        self.pivot = pivot;
        self
    }

    /// Return the log-polynomial degree $d$.
    pub const fn degree(&self) -> usize {
        self.specs.len() - 1
    }

    /// Fallibly return the parameter handle for coefficient $c_k$, or `None` if `k > degree`.
    pub fn try_coeff(&self, k: usize) -> Option<ParamId> {
        (k < self.specs.len()).then(|| self.param_id(self.specs[k].name))
    }

    /// Handle for log-polynomial coefficient $c_k$ (`0 <= k <= degree`).
    ///
    /// # Panics
    /// Panics if `k > self.degree()`. Use [`LogPolynomial::try_coeff`] for fallible access.
    pub fn coeff(&self, k: usize) -> ParamId {
        self.try_coeff(k).unwrap_or_else(|| {
            panic!(
                "LogPolynomial::coeff({k}) out of bounds for degree {}",
                self.degree()
            )
        })
    }
}

impl Component<f64> for LogPolynomial {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "LogPolynomial"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &self.specs
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let n_terms = self.specs.len();
        if x.len() < n_terms || x.len() != y.len() || self.pivot <= 0.0 {
            return;
        }
        let pos: Vec<(f64, f64)> = x
            .iter()
            .zip(y.iter())
            .filter(|&(&xi, &yi)| xi > 0.0 && yi > 0.0)
            .map(|(&xi, &yi)| ((xi / self.pivot).ln(), yi.ln()))
            .collect();
        if pos.len() < n_terms {
            return;
        }
        let a = DMatrix::from_fn(pos.len(), n_terms, |r, c| pos[r].0.powi(c as i32));
        let ly: Vec<f64> = pos.iter().map(|p| p.1).collect();
        if let Some(c) = ols_svd_solve(a, &ly) {
            for k in 0..n_terms {
                drop(params.set(self.coeff(k), c[k]));
            }
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            if xi <= 0.0 || self.pivot <= 0.0 {
                *oi = f64::NAN;
                continue;
            }
            let u = (xi / self.pivot).ln();
            let mut acc = 0.0_f64;
            for &ck in p.iter().rev() {
                acc = acc.mul_add(u, ck);
            }
            *oi = acc.exp();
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
            if x[i] <= 0.0 || self.pivot <= 0.0 {
                out[i] = f64::NAN;
                for k in 0..n_terms {
                    jac_col_major[k * m + i] = f64::NAN;
                }
                continue;
            }
            let u = (x[i] / self.pivot).ln();
            let mut acc = 0.0_f64;
            for &ck in p.iter().rev() {
                acc = acc.mul_add(u, ck);
            }
            let f = acc.exp();
            out[i] = f;
            let mut pow = 1.0_f64;
            for k in 0..n_terms {
                jac_col_major[k * m + i] = f * pow;
                if k + 1 < n_terms {
                    pow *= u;
                }
            }
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            if xi <= 0.0 || self.pivot <= 0.0 {
                *oi = Jet2::constant(f64::NAN);
                continue;
            }
            let u = Jet2::constant((xi / self.pivot).ln());
            let mut acc = Jet2::constant(0.0);
            for &ck in local_jets.iter().rev() {
                acc = acc * u + ck;
            }
            *oi = acc.exp();
        }
        true
    }
}

impl_model_ops!(LogPolynomial);

// ===========================================================================
// ResolutionCurve: sqrt(a + b*x + c*x^2) — detector FWHM(E) curve
// ===========================================================================

const RES_SPECS: [ParamSpec; 3] = [
    ParamSpec::new("a", 0.5, ParamLinearity::Nonlinear).with_min(0.0),
    ParamSpec::new("b", 1e-3, ParamLinearity::Nonlinear).with_min(0.0),
    ParamSpec::new("c", 0.0, ParamLinearity::Nonlinear).with_min(0.0),
];

const RADICAND_FLOOR: f64 = 1e-18;

/// General detector FWHM resolution curve $\text{FWHM}(E) = \sqrt{a + b E + c E^2}$
/// (electronic noise $a$, Fano statistics $b E$, and incomplete charge collection $c E^2$).
#[derive(Debug, Clone)]
pub struct ResolutionCurve {
    prefix: String,
}

impl ResolutionCurve {
    /// Create a new [`ResolutionCurve`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the constant electronic-noise term $a \ge 0$.
    pub fn a(&self) -> ParamId {
        self.param_id("a")
    }

    /// Parameter handle for the linear Fano-statistics term $b \ge 0$.
    pub fn b(&self) -> ParamId {
        self.param_id("b")
    }

    /// Parameter handle for the quadratic charge-collection term $c \ge 0$.
    pub fn c(&self) -> ParamId {
        self.param_id("c")
    }
}

impl Component<f64> for ResolutionCurve {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "ResolutionCurve"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &RES_SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let m = x.len();
        if m < 3 || m != y.len() {
            return;
        }
        let a = DMatrix::from_fn(m, 3, |r, c| x[r].powi(c as i32));
        let y2: Vec<f64> = y.iter().map(|&yi| yi * yi).collect();
        if let Some(c) = ols_svd_solve(a, &y2) {
            drop(params.set(self.a(), c[0].max(1e-6)));
            drop(params.set(self.b(), c[1].max(1e-8)));
            drop(params.set(self.c(), c[2].max(0.0)));
        }
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, b, c) = (p[0], p[1], p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = c.mul_add(xi, b).mul_add(xi, a).max(RADICAND_FLOOR).sqrt();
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
        let (a, b, c) = (p[0], p[1], p[2]);
        let (col_a, rest) = jac_col_major.split_at_mut(m);
        let (col_b, col_c) = rest.split_at_mut(m);
        for i in 0..m {
            let xi = x[i];
            let rad = c.mul_add(xi, b).mul_add(xi, a);
            if rad <= RADICAND_FLOOR {
                out[i] = RADICAND_FLOOR.sqrt();
                col_a[i] = 0.0;
                col_b[i] = 0.0;
                col_c[i] = 0.0;
            } else {
                let f = rad.sqrt();
                let inv_2f = 0.5 / f;
                out[i] = f;
                col_a[i] = inv_2f;
                col_b[i] = xi * inv_2f;
                col_c[i] = xi * xi * inv_2f;
            }
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, b, c) = (local_jets[0], local_jets[1], local_jets[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let xj = Jet2::constant(xi);
            let rad = a + xj * (b + xj * c);
            *oi = if rad.val <= RADICAND_FLOOR {
                Jet2::constant(RADICAND_FLOOR.sqrt())
            } else {
                rad.sqrt()
            };
        }
        true
    }
}

impl_model_ops!(ResolutionCurve);
