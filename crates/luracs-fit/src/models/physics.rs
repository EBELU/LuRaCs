//! General physics & detector calibration curve models:
//! - [`Exponential`]: $A \exp(-k x)$ (attenuation & decay)
//! - [`PowerLaw`]: $A \, x^{\alpha}$
//! - [`LogPolynomial`]: $\exp\!\left(\sum_{k=0}^d c_k (\ln x)^k\right)$ (detector efficiency)
//! - [`ResolutionCurve`]: $\sqrt{a + b x + c x^2}$ (general detector FWHM/resolution)

use crate::autodiff::{Dual, Jet2, Scalar};
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::ParamId;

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
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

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
// PowerLaw: f(x) = amplitude * x^exponent
// ===========================================================================

const POW_SPECS: [ParamSpec; 2] = [
    ParamSpec::new("amplitude", 1.0, ParamLinearity::Linear),
    ParamSpec::new("exponent", -0.5, ParamLinearity::Nonlinear),
];

/// Power-law model $f(x) = A \, x^{\alpha}$ (includes $k / \sqrt{E}$ when $\alpha = -0.5$).
#[derive(Debug, Clone)]
pub struct PowerLaw {
    prefix: String,
}

impl PowerLaw {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn amplitude(&self) -> ParamId {
        self.param_id("amplitude")
    }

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

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, alpha) = (p[0], p[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = a * xi.powf(alpha);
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
            let xp = x[i].powf(alpha);
            let f = a * xp;
            out[i] = f;
            col_a[i] = xp;
            col_alpha[i] = f * x[i].ln();
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, alpha) = (local_jets[0], local_jets[1]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let lnx = Jet2::constant(xi.ln());
            *oi = a * (alpha * lnx).exp();
        }
        true
    }
}

impl_model_ops!(PowerLaw);

// ===========================================================================
// LogPolynomial: exp(sum_{k=0}^d c_k * (ln x)^k) — detector efficiency curve
// ===========================================================================

const LOGPOLY_NAMES: [&str; 6] = ["c0", "c1", "c2", "c3", "c4", "c5"];

/// Log-polynomial efficiency model $f(x) = \exp\!\left(\sum_{k=0}^{d} c_k (\ln x)^k\right)$
/// (degree `1..=5`, default degree `3` matches standard 4-parameter HPGe/NaI efficiency).
#[derive(Debug, Clone)]
pub struct LogPolynomial {
    prefix: String,
    specs: Vec<ParamSpec>,
}

impl LogPolynomial {
    pub fn new(prefix: impl Into<String>, degree: usize) -> Self {
        let deg = degree.min(LOGPOLY_NAMES.len() - 1);
        let specs = (0..=deg)
            .map(|k| ParamSpec::new(LOGPOLY_NAMES[k], 0.0, ParamLinearity::Nonlinear))
            .collect();
        Self {
            prefix: prefix.into(),
            specs,
        }
    }

    pub fn coeff(&self, k: usize) -> ParamId {
        self.param_id(LOGPOLY_NAMES[k.min(self.specs.len() - 1)])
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

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u = xi.ln();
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
            let u = x[i].ln();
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
            let u = Jet2::constant(xi.ln());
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

/// General detector FWHM resolution curve $\text{FWHM}(E) = \sqrt{a + b E + c E^2}$
/// (electronic noise $a$, Fano statistics $b E$, and incomplete charge collection $c E^2$).
#[derive(Debug, Clone)]
pub struct ResolutionCurve {
    prefix: String,
}

impl ResolutionCurve {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn a(&self) -> ParamId {
        self.param_id("a")
    }

    pub fn b(&self) -> ParamId {
        self.param_id("b")
    }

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

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (a, b, c) = (p[0], p[1], p[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = c.mul_add(xi, b).mul_add(xi, a).max(1e-18).sqrt();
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
            let f = c.mul_add(xi, b).mul_add(xi, a).max(1e-18).sqrt();
            let inv_2f = 0.5 / f;
            out[i] = f;
            col_a[i] = inv_2f;
            col_b[i] = xi * inv_2f;
            col_c[i] = xi * xi * inv_2f;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (a, b, c) = (local_jets[0], local_jets[1], local_jets[2]);
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let xj = Jet2::constant(xi);
            *oi = (a + xj * (b + xj * c)).sqrt();
        }
        true
    }
}

impl_model_ops!(ResolutionCurve);

// Keep Dual imported cleanly for future extensions
#[allow(dead_code)]
const fn _assert_dual_available(_: Dual) {}
