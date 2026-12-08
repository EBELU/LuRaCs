//! Exact Voigt line-shape component (Gaussian $\otimes$ Lorentzian convolution)
//! evaluated via the complex Faddeeva function $w(z) = e^{-z^2}\operatorname{erfc}(-i z)$:
//!
//! $$f(x) = \frac{A}{\sqrt{2\pi}\,\sigma}\,\operatorname{Re}\!\left[w\!\left(\frac{(x - \mu) + i\gamma}{\sqrt{2}\,\sigma}\right)\right]$$
//!
//! Parameterized by total integrated `area` ($A$, linear), `center` ($\mu$),
//! Gaussian `sigma` ($\sigma$), and Lorentzian HWHM `gamma` ($\gamma$).

use std::f64::consts::{FRAC_2_SQRT_PI, SQRT_2, TAU};

use crate::autodiff::Jet2;
use crate::component::{Component, DerivedSpec, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{DerivedId, ParamId, Parameters};
use crate::special::faddeeva_w;

const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

const VOIGT_SPECS: [ParamSpec; 4] = [
    ParamSpec::new("area", 100.0, ParamLinearity::Linear).with_min(0.0),
    ParamSpec::new("center", 0.0, ParamLinearity::Nonlinear),
    ParamSpec::new("sigma", 1.0, ParamLinearity::Nonlinear).with_min(1e-9),
    ParamSpec::new("gamma", 0.5, ParamLinearity::Nonlinear).with_min(0.0),
];

/// Olivero & Longbothum (1977) Voigt FWHM approximation (accurate to 0.02%):
/// $f_V \approx 0.5346 f_L + \sqrt{0.2166 f_L^2 + f_G^2}$, where $f_G = 2\sqrt{2\ln 2}\,\sigma$, $f_L = 2\gamma$.
fn eval_voigt_fwhm(p: &[f64]) -> f64 {
    let fg = FWHM_PER_SIGMA * p[2];
    let fl = 2.0 * p[3];
    0.5346f64.mul_add(fl, 0.2166f64.mul_add(fl * fl, fg * fg).sqrt())
}

fn grad_voigt_fwhm(p: &[f64], g: &mut [f64]) {
    let fg = FWHM_PER_SIGMA * p[2];
    let fl = 2.0 * p[3];
    let root = 0.2166f64.mul_add(fl * fl, fg * fg).sqrt().max(1e-18);
    g[0] = 0.0;
    g[1] = 0.0;
    g[2] = FWHM_PER_SIGMA * (fg / root);
    g[3] = 2.0 * (0.5346 + 0.2166 * fl / root);
}

const VOIGT_DERIVED: [DerivedSpec; 1] = [DerivedSpec {
    name: "fwhm",
    eval: eval_voigt_fwhm,
    grad: grad_voigt_fwhm,
}];

/// Exact normalized Voigt profile component (`area`, `center`, `sigma`, `gamma`).
#[derive(Debug, Clone)]
pub struct Voigt {
    prefix: String,
}

impl Voigt {
    /// Create a new [`Voigt`] component with the given parameter `prefix`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Parameter handle for the integrated peak area $A$ (linear parameter).
    pub fn area(&self) -> ParamId {
        self.param_id("area")
    }

    /// Parameter handle for the peak center $\mu$.
    pub fn center(&self) -> ParamId {
        self.param_id("center")
    }

    /// Parameter handle for the Gaussian standard deviation $\sigma > 0$.
    pub fn sigma(&self) -> ParamId {
        self.param_id("sigma")
    }

    /// Parameter handle for the Lorentzian half-width at half-maximum $\gamma > 0$.
    pub fn gamma(&self) -> ParamId {
        self.param_id("gamma")
    }

    /// Derived quantity handle for the Olivero-Longbothum Voigt FWHM approximation.
    pub fn fwhm(&self) -> DerivedId {
        self.derived_id("fwhm")
    }
}

impl Component<f64> for Voigt {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Voigt"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &VOIGT_SPECS
    }

    fn derived_specs(&self) -> &[DerivedSpec] {
        &VOIGT_DERIVED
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
        let sigma = (span / 10.0).max(1e-4);
        let gamma = 0.5 * sigma;
        let area = ((max_y - min_y).max(1e-6) * TAU.sqrt() * sigma * 1.4).max(1e-6);
        drop(params.set(self.area(), area));
        drop(params.set(self.center(), x[max_idx]));
        drop(params.set(self.sigma(), sigma));
        drop(params.set(self.gamma(), gamma));
    }

    fn eval_into(&self, x: &[f64], p: &[f64], out: &mut [f64]) {
        let (area, mu, sig, gam) = (p[0], p[1], p[2], p[3]);
        let inv_s2_sig = 1.0 / (SQRT_2 * sig);
        let pre = area / (TAU.sqrt() * sig);
        let v_im = gam * inv_s2_sig;
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let u_re = (xi - mu) * inv_s2_sig;
            let (vr, _) = faddeeva_w(u_re, v_im);
            *oi = pre * vr;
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
        let (area, mu, sig, gam) = (p[0], p[1], p[2], p[3]);
        let inv_sig = 1.0 / sig;
        let inv_s2_sig = 1.0 / (SQRT_2 * sig);
        let norm = 1.0 / (TAU.sqrt() * sig);
        let pre = area * norm;
        let v = gam * inv_s2_sig;

        let (col_a, r1) = jac_col_major.split_at_mut(m);
        let (col_mu, r2) = r1.split_at_mut(m);
        let (col_sig, col_gam) = r2.split_at_mut(m);

        for i in 0..m {
            let u = (x[i] - mu) * inv_s2_sig;
            let (vr, li) = faddeeva_w(u, v);
            let f = pre * vr;
            out[i] = f;
            col_a[i] = norm * vr;

            // w'(z) = 2(v L - u V) + i [2/sqrt(pi) - 2(u L + v V)]
            // dV/du = Re[w'(z)], dV/dv = -Im[w'(z)]
            let dv_du = 2.0 * v.mul_add(li, -u * vr);
            let dv_dv = 2.0f64.mul_add(u.mul_add(li, v * vr), -FRAC_2_SQRT_PI);

            col_mu[i] = pre * dv_du * (-inv_s2_sig);
            col_gam[i] = pre * dv_dv * inv_s2_sig;
            col_sig[i] = pre.mul_add(-dv_du.mul_add(u, dv_dv * v), -f) * inv_sig;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let (area, mu, sig, gam) = (local_jets[0], local_jets[1], local_jets[2], local_jets[3]);
        let s2_sig = Jet2::constant(SQRT_2) * sig;
        let pre = area / (Jet2::constant(TAU.sqrt()) * sig);
        let vj = gam / s2_sig;

        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            let uj = (Jet2::constant(xi) - mu) / s2_sig;
            let (u0, v0) = (uj.val, vj.val);
            let (vr, li) = faddeeva_w(u0, v0);

            // w'(z0) = w1r + i * w1i
            let w1r = 2.0 * v0.mul_add(li, -u0 * vr);
            let w1i = (-2.0_f64).mul_add(u0.mul_add(li, v0 * vr), FRAC_2_SQRT_PI);

            // w''(z0) = -2 * w(z0) - 2 * z0 * w'(z0)
            let w2r = (-2.0_f64).mul_add(vr, -2.0 * u0.mul_add(w1r, -v0 * w1i));
            let w2i = (-2.0_f64).mul_add(li, -2.0 * u0.mul_add(w1i, v0 * w1r));

            // Re[w(z(t))] via 2nd-order complex Taylor expansion
            let d1 = w1r.mul_add(uj.d1, -w1i * vj.d1);
            let z1_re2 = uj.d1.mul_add(uj.d1, -vj.d1 * vj.d1);
            let z1_im2 = 2.0 * uj.d1 * vj.d1;
            let d2 = w2r.mul_add(
                z1_re2,
                (-w2i).mul_add(z1_im2, w1r.mul_add(uj.d2, -w1i * vj.d2)),
            );

            *oi = pre * Jet2::new(vr, d1, d2);
        }
        true
    }
}

impl_model_ops!(Voigt);
