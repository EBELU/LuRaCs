//! Zero-allocation forward-mode automatic differentiation (`Scalar`, `Dual`, `Jet2`).
//!
//! - [`Dual`] carries `(value, d/dt)` for exact first-order Jacobians and nonlinear
//!   parameter ties (`Tie::expr`).
//! - [`Jet2`] carries `(value, d/dt, d²/dt²)` representing the truncated Taylor
//!   series $u(t) = u_0 + u_1 t + \tfrac{1}{2} u_2 t^2 + O(t^3)$, enabling exact
//!   directional second derivatives $f_{vv}$ for Geodesic Acceleration in
//!   Levenberg-Marquardt without finite-difference cancellation.

use std::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Sub, SubAssign};

use crate::special;

/// Real scalar abstraction implemented by `f64`, [`Dual`], and [`Jet2`].
///
/// Write a model kernel once generic over `S: Scalar` to automatically obtain
/// fast `f64` evaluation, exact `Dual` Jacobians, and exact `Jet2` directional
/// second derivatives.
pub trait Scalar:
    Copy
    + Clone
    + std::fmt::Debug
    + PartialOrd
    + Send
    + Sync
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
    + AddAssign
    + SubAssign
    + MulAssign
    + DivAssign
    + 'static
{
    /// Lift a real constant into `Self` (with zero derivatives).
    fn constant(v: f64) -> Self;

    /// Extract the primal `f64` value.
    fn value(self) -> f64;

    /// Exponential function $e^x$.
    fn exp(self) -> Self;
    /// Natural logarithm $\ln(x)$.
    fn ln(self) -> Self;
    /// Square root $\sqrt{x}$.
    fn sqrt(self) -> Self;
    /// Sine $\sin(x)$.
    fn sin(self) -> Self;
    /// Cosine $\cos(x)$.
    fn cos(self) -> Self;
    /// Absolute value $|x|$.
    fn abs(self) -> Self;
    /// Integer power $x^n$.
    fn powi(self, n: i32) -> Self;
    /// Real power $x^p$.
    fn powf(self, p: f64) -> Self;
    /// Gauss error function $\operatorname{erf}(x)$.
    fn erf(self) -> Self;
    /// Complementary error function $\operatorname{erfc}(x) = 1 - \operatorname{erf}(x)$.
    fn erfc(self) -> Self;
    /// Scaled complementary error function $\operatorname{erfcx}(x) = e^{x^2}\operatorname{erfc}(x)$.
    fn erfcx(self) -> Self;

    /// Fused multiply-add `self * a + b`.
    #[inline]
    fn mul_add(self, a: Self, b: Self) -> Self {
        self * a + b
    }
}

impl Scalar for f64 {
    #[inline]
    fn constant(v: f64) -> Self {
        v
    }
    #[inline]
    fn value(self) -> f64 {
        self
    }
    #[inline]
    fn exp(self) -> Self {
        Self::exp(self)
    }
    #[inline]
    fn ln(self) -> Self {
        Self::ln(self)
    }
    #[inline]
    fn sqrt(self) -> Self {
        Self::sqrt(self)
    }
    #[inline]
    fn sin(self) -> Self {
        Self::sin(self)
    }
    #[inline]
    fn cos(self) -> Self {
        Self::cos(self)
    }
    #[inline]
    fn abs(self) -> Self {
        Self::abs(self)
    }
    #[inline]
    fn powi(self, n: i32) -> Self {
        Self::powi(self, n)
    }
    #[inline]
    fn powf(self, p: f64) -> Self {
        Self::powf(self, p)
    }
    #[inline]
    fn erf(self) -> Self {
        special::erf(self)
    }
    #[inline]
    fn erfc(self) -> Self {
        special::erfc(self)
    }
    #[inline]
    fn erfcx(self) -> Self {
        special::erfcx(self)
    }
    #[inline]
    fn mul_add(self, a: Self, b: Self) -> Self {
        Self::mul_add(self, a, b)
    }
}

// ===========================================================================
// Dual (1st-order forward-mode AD)
// ===========================================================================

/// First-order forward-mode dual number $a + b\varepsilon$ ($\varepsilon^2 = 0$).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dual {
    /// Primal (real) value $a$.
    pub re: f64,
    /// First-order directional derivative (dual part) $b$.
    pub eps: f64,
}

impl Dual {
    /// Construct a dual number $a + b\varepsilon$.
    #[inline]
    pub const fn new(re: f64, eps: f64) -> Self {
        Self { re, eps }
    }

    /// Construct a constant dual number with zero derivative ($a + 0\varepsilon$).
    #[inline]
    pub const fn constant(re: f64) -> Self {
        Self { re, eps: 0.0 }
    }

    /// Construct an independent variable with unit derivative ($a + 1\varepsilon$).
    #[inline]
    pub const fn variable(re: f64) -> Self {
        Self { re, eps: 1.0 }
    }

    #[inline]
    fn chain(self, g0: f64, g1: f64) -> Self {
        Self {
            re: g0,
            eps: if self.eps == 0.0 { 0.0 } else { g1 * self.eps },
        }
    }
}

impl PartialOrd for Dual {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.re.partial_cmp(&other.re)
    }
}

impl Add for Dual {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.eps + rhs.eps)
    }
}
impl AddAssign for Dual {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.re += rhs.re;
        self.eps += rhs.eps;
    }
}
impl Sub for Dual {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.eps - rhs.eps)
    }
}
impl SubAssign for Dual {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.re -= rhs.re;
        self.eps -= rhs.eps;
    }
}
impl Mul for Dual {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re * rhs.re,
            self.eps.mul_add(rhs.re, self.re * rhs.eps),
        )
    }
}
impl MulAssign for Dual {
    #[inline]
    fn mul_assign(&mut self, rhs: Self) {
        *self = *self * rhs;
    }
}
impl Div for Dual {
    type Output = Self;
    #[inline]
    fn div(self, rhs: Self) -> Self {
        let q = self.re / rhs.re;
        Self::new(q, q.mul_add(-rhs.eps, self.eps) / rhs.re)
    }
}
impl DivAssign for Dual {
    #[inline]
    fn div_assign(&mut self, rhs: Self) {
        *self = *self / rhs;
    }
}
impl Neg for Dual {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.re, -self.eps)
    }
}

impl Scalar for Dual {
    #[inline]
    fn constant(v: f64) -> Self {
        Self::constant(v)
    }
    #[inline]
    fn value(self) -> f64 {
        self.re
    }
    #[inline]
    fn exp(self) -> Self {
        let e = self.re.exp();
        self.chain(e, e)
    }
    #[inline]
    fn ln(self) -> Self {
        self.chain(self.re.ln(), 1.0 / self.re)
    }
    #[inline]
    fn sqrt(self) -> Self {
        let s = self.re.sqrt();
        self.chain(s, 0.5 / s)
    }
    #[inline]
    fn sin(self) -> Self {
        let (s, c) = self.re.sin_cos();
        self.chain(s, c)
    }
    #[inline]
    fn cos(self) -> Self {
        let (s, c) = self.re.sin_cos();
        self.chain(c, -s)
    }
    #[inline]
    fn abs(self) -> Self {
        let sign = if self.re < 0.0 {
            -1.0
        } else if self.re > 0.0 {
            1.0
        } else {
            0.0
        };
        self.chain(self.re.abs(), sign)
    }
    #[inline]
    fn powi(self, n: i32) -> Self {
        if n == 0 {
            return Self::constant(1.0);
        }
        self.chain(self.re.powi(n), f64::from(n) * self.re.powi(n - 1))
    }
    #[inline]
    fn powf(self, p: f64) -> Self {
        if p == 0.0 {
            return Self::constant(1.0);
        }
        self.chain(self.re.powf(p), p * self.re.powf(p - 1.0))
    }
    #[inline]
    fn erf(self) -> Self {
        self.chain(special::erf(self.re), special::erf_deriv(self.re))
    }
    #[inline]
    fn erfc(self) -> Self {
        self.chain(special::erfc(self.re), -special::erf_deriv(self.re))
    }
    #[inline]
    fn erfcx(self) -> Self {
        self.chain(special::erfcx(self.re), special::erfcx_deriv(self.re))
    }
}

// ===========================================================================
// Jet2 (2nd-order directional Taylor arithmetic for Geodesic Acceleration)
// ===========================================================================

/// Second-order truncated Taylor jet $u(t) = \text{val} + d_1 t + \tfrac{1}{2} d_2 t^2 + O(t^3)$.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Jet2 {
    /// Primal value $u(0)$.
    pub val: f64,
    /// First directional derivative $u'(0)$.
    pub d1: f64,
    /// Second directional derivative $u''(0)$.
    pub d2: f64,
}

impl Jet2 {
    /// Construct a second-order Taylor jet from `(val, d1, d2)`.
    #[inline]
    pub const fn new(val: f64, d1: f64, d2: f64) -> Self {
        Self { val, d1, d2 }
    }

    /// Construct a constant jet with zero first and second derivatives.
    #[inline]
    pub const fn constant(val: f64) -> Self {
        Self {
            val,
            d1: 0.0,
            d2: 0.0,
        }
    }

    #[inline]
    fn chain(self, g0: f64, g1: f64, g2: f64) -> Self {
        let d1 = if self.d1 == 0.0 { 0.0 } else { g1 * self.d1 };
        let term2 = if self.d2 == 0.0 { 0.0 } else { g1 * self.d2 };
        let d2 = if self.d1 == 0.0 {
            term2
        } else {
            g2.mul_add(self.d1 * self.d1, term2)
        };
        Self { val: g0, d1, d2 }
    }
}

impl PartialOrd for Jet2 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.val.partial_cmp(&other.val)
    }
}

impl Add for Jet2 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.val + rhs.val, self.d1 + rhs.d1, self.d2 + rhs.d2)
    }
}
impl AddAssign for Jet2 {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.val += rhs.val;
        self.d1 += rhs.d1;
        self.d2 += rhs.d2;
    }
}
impl Sub for Jet2 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.val - rhs.val, self.d1 - rhs.d1, self.d2 - rhs.d2)
    }
}
impl SubAssign for Jet2 {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.val -= rhs.val;
        self.d1 -= rhs.d1;
        self.d2 -= rhs.d2;
    }
}
impl Mul for Jet2 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.val * rhs.val,
            self.d1.mul_add(rhs.val, self.val * rhs.d1),
            self.d2
                .mul_add(rhs.val, (2.0 * self.d1).mul_add(rhs.d1, self.val * rhs.d2)),
        )
    }
}
impl MulAssign for Jet2 {
    #[inline]
    fn mul_assign(&mut self, rhs: Self) {
        *self = *self * rhs;
    }
}
impl Div for Jet2 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: Self) -> Self {
        let q = self.val / rhs.val;
        let q1 = q.mul_add(-rhs.d1, self.d1) / rhs.val;
        let q2 = (2.0 * q1).mul_add(-rhs.d1, q.mul_add(-rhs.d2, self.d2)) / rhs.val;
        Self::new(q, q1, q2)
    }
}
impl DivAssign for Jet2 {
    #[inline]
    fn div_assign(&mut self, rhs: Self) {
        *self = *self / rhs;
    }
}
impl Neg for Jet2 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.val, -self.d1, -self.d2)
    }
}

impl Scalar for Jet2 {
    #[inline]
    fn constant(v: f64) -> Self {
        Self::constant(v)
    }
    #[inline]
    fn value(self) -> f64 {
        self.val
    }
    #[inline]
    fn exp(self) -> Self {
        let e = self.val.exp();
        self.chain(e, e, e)
    }
    #[inline]
    fn ln(self) -> Self {
        let inv = 1.0 / self.val;
        self.chain(self.val.ln(), inv, -inv * inv)
    }
    #[inline]
    fn sqrt(self) -> Self {
        let s = self.val.sqrt();
        let inv_2s = 0.5 / s;
        self.chain(s, inv_2s, -0.5 * inv_2s / self.val)
    }
    #[inline]
    fn sin(self) -> Self {
        let (s, c) = self.val.sin_cos();
        self.chain(s, c, -s)
    }
    #[inline]
    fn cos(self) -> Self {
        let (s, c) = self.val.sin_cos();
        self.chain(c, -s, -c)
    }
    #[inline]
    fn abs(self) -> Self {
        let sign = if self.val < 0.0 {
            -1.0
        } else if self.val > 0.0 {
            1.0
        } else {
            0.0
        };
        self.chain(self.val.abs(), sign, 0.0)
    }
    #[inline]
    fn powi(self, n: i32) -> Self {
        if n == 0 {
            return Self::constant(1.0);
        }
        let nf = f64::from(n);
        let g1 = nf * self.val.powi(n - 1);
        let g2 = if n == 1 {
            0.0
        } else {
            nf * f64::from(n - 1) * self.val.powi(n - 2)
        };
        self.chain(self.val.powi(n), g1, g2)
    }
    #[inline]
    fn powf(self, p: f64) -> Self {
        if p == 0.0 {
            return Self::constant(1.0);
        }
        let g1 = p * self.val.powf(p - 1.0);
        let g2 = p * (p - 1.0) * self.val.powf(p - 2.0);
        self.chain(self.val.powf(p), g1, g2)
    }
    #[inline]
    fn erf(self) -> Self {
        let g1 = special::erf_deriv(self.val);
        let g2 = -2.0 * self.val * g1;
        self.chain(special::erf(self.val), g1, g2)
    }
    #[inline]
    fn erfc(self) -> Self {
        let g1 = -special::erf_deriv(self.val);
        let g2 = -2.0 * self.val * g1;
        self.chain(special::erfc(self.val), g1, g2)
    }
    #[inline]
    fn erfcx(self) -> Self {
        let g0 = special::erfcx(self.val);
        let g1 = special::erfcx_deriv(self.val);
        let g2 = special::erfcx_deriv2(self.val);
        self.chain(g0, g1, g2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_and_jet2_match_central_differences() {
        let x0 = 1.35_f64;
        let h = 1e-5;
        let f = |x: f64| (x * x).exp() * special::erfcx(x) / (1.0 + x.ln());
        let f_dual = |x: Dual| (x * x).exp() * x.erfcx() / (Dual::constant(1.0) + x.ln());
        let f_jet = |x: Jet2| (x * x).exp() * x.erfcx() / (Jet2::constant(1.0) + x.ln());

        let d = f_dual(Dual::variable(x0));
        let j = f_jet(Jet2::new(x0, 1.0, 0.0));

        let fd1 = (f(x0 + h) - f(x0 - h)) / (2.0 * h);
        // Central diff of exact 1st derivative avoids f64 h^2 cancellation
        let fd2 = (f_dual(Dual::variable(x0 + h)).eps - f_dual(Dual::variable(x0 - h)).eps)
            / (2.0 * h);

        assert!((d.re - f(x0)).abs() < 1e-14);
        assert!((d.eps - fd1).abs() / fd1.abs() < 1e-8);
        assert!((j.val - f(x0)).abs() < 1e-14);
        assert!((j.d1 - d.eps).abs() < 1e-14);
        assert!((j.d2 - fd2).abs() / fd2.abs() < 1e-8);

        // Zero-derivative constant at singular point (0.0 * inf must be 0.0, not NaN!)
        let d_zero = (Dual::variable(3.0) * Dual::constant(0.0)).sqrt();
        assert_eq!(d_zero.re, 0.0);
        assert_eq!(d_zero.eps, 0.0);
        let j_zero = (Jet2::new(3.0, 1.0, 0.0) * Jet2::constant(0.0)).sqrt();
        assert_eq!(j_zero.val, 0.0);
        assert_eq!(j_zero.d1, 0.0);
        assert_eq!(j_zero.d2, 0.0);
    }
}
