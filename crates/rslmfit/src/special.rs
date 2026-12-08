//! Pure-Rust high-precision special functions (`erf`, `erfc`, `erfcx`, `faddeeva_w`).
//!
//! - [`erf`] and [`erfc`] delegate directly to [`libm`] (IEEE-754 `< 1 ULP` including
//!   the full subnormal tail).
//! - [`erfcx`] implements W. J. Cody's (1969) scaled rational Chebyshev approximations
//!   (`Math. Comp.` 23, 631–637) for $|x| > 0.46875$ and `exp(x^2) * libm::erfc(x)` near zero.
//! - [`faddeeva_w`] evaluates the complex Faddeeva function $w(z) = e^{-z^2}\operatorname{erfc}(-iz)$
//!   to ~15 decimal digits with zero lookup tables.

#![expect(
    clippy::excessive_precision,
    reason = "Preserve Cody (1969) published scaled rational Chebyshev coefficients verbatim"
)]

use std::f64::consts::FRAC_2_SQRT_PI;

const THRESH: f64 = 0.46875;
const SQRT_PI_INV: f64 = 0.564_189_583_547_756_3; // 1 / sqrt(pi)
const X_NEG: f64 = -26.628; // erfcx(x) overflows f64 below ~-26.63

// Scaled rational Chebyshev coefficients for erfcx(y), 0.46875 < y <= 4.0
const C: [f64; 9] = [
    5.641_884_969_886_700_9e-01,
    8.883_149_794_388_375_9e00,
    6.611_919_063_714_163_0e01,
    2.986_351_381_974_001_3e02,
    8.819_522_212_417_690_9e02,
    1.712_047_612_634_070_6e03,
    2.051_078_377_826_071_5e03,
    1.230_339_354_797_997_3e03,
    2.153_115_354_744_038_5e-08,
];
const D: [f64; 8] = [
    1.574_492_611_070_983_5e01,
    1.176_939_508_913_124_9e02,
    5.371_811_018_620_098_6e02,
    1.621_389_574_566_690_2e03,
    3.290_799_235_733_459_6e03,
    4.362_619_090_143_247_2e03,
    3.439_367_674_143_721_6e03,
    1.230_339_354_803_749_4e03,
];

// Scaled rational Chebyshev coefficients for erfcx(y), y > 4.0
const P: [f64; 6] = [
    3.053_266_349_612_323_4e-01,
    3.603_448_999_498_044_4e-01,
    1.257_817_261_112_292_5e-01,
    1.608_378_514_874_227_7e-02,
    6.587_491_615_298_378_0e-04,
    1.631_538_713_730_209_8e-02,
];
const Q: [f64; 5] = [
    2.568_520_192_289_822_4e00,
    1.872_952_849_923_460_5e00,
    5.279_051_029_514_284_1e-01,
    6.051_834_131_244_131_9e-02,
    2.335_204_976_268_691_9e-03,
];

/// Gauss error function $\operatorname{erf}(x) = \frac{2}{\sqrt{\pi}} \int_0^x e^{-t^2}\,dt$.
#[inline]
pub fn erf(x: f64) -> f64 {
    libm::erf(x)
}

/// Complementary error function $\operatorname{erfc}(x) = 1 - \operatorname{erf}(x)$.
#[inline]
pub fn erfc(x: f64) -> f64 {
    libm::erfc(x)
}

/// Scaled complementary error function $\operatorname{erfcx}(x) = e^{x^2}\operatorname{erfc}(x)$.
///
/// Remains finite and bounded in $(0, 1]$ for all $x \ge 0$, avoiding
/// $\infty \cdot 0 = \text{NaN}$ overflow in Bortel / EMG peak shapes.
#[inline]
pub fn erfcx(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let y = x.abs();
    if y <= THRESH {
        return (x * x).exp() * libm::erfc(x);
    }

    let res = if y <= 4.0 {
        let mut xnum = C[8] * y;
        let mut xden = y;
        for i in 0..7 {
            xnum = (xnum + C[i]) * y;
            xden = (xden + D[i]) * y;
        }
        (xnum + C[7]) / (xden + D[7])
    } else {
        let ysq = 1.0 / (y * y);
        let mut xnum = P[5] * ysq;
        let mut xden = ysq;
        for i in 0..4 {
            xnum = (xnum + P[i]) * ysq;
            xden = (xden + Q[i]) * ysq;
        }
        let r = ysq * (xnum + P[4]) / (xden + Q[4]);
        (SQRT_PI_INV - r) / y
    };

    if x < 0.0 {
        if x < X_NEG {
            return f64::INFINITY;
        }
        // Split x into exact 1/16ths to avoid precision loss in exp(x^2)
        let ysq = (x * 16.0).trunc() / 16.0;
        let del = (x - ysq) * (x + ysq);
        let exp_pos = (ysq * ysq).exp() * del.exp();
        (exp_pos + exp_pos) - res
    } else {
        res
    }
}

/// Exact derivative $\frac{d}{dx}\operatorname{erf}(x) = \frac{2}{\sqrt{\pi}} e^{-x^2}$.
#[inline]
pub fn erf_deriv(x: f64) -> f64 {
    FRAC_2_SQRT_PI * (-x * x).exp()
}

/// Exact derivative $\frac{d}{dx}\operatorname{erfcx}(x) = 2x\,\operatorname{erfcx}(x) - \frac{2}{\sqrt{\pi}}$.
///
/// Uses a 5-term asymptotic expansion for $x > 20$ to avoid catastrophic
/// subtraction cancellation as $2x\,\operatorname{erfcx}(x) \to 2/\sqrt{\pi}$.
#[inline]
pub fn erfcx_deriv(x: f64) -> f64 {
    if x > 20.0 {
        let u = 1.0 / (x * x);
        // erfcx'(x) = -1/(sqrt(pi)*x^2) * (1 - 3/2 u + 15/4 u^2 - 105/8 u^3 + 945/16 u^4)
        let poly = (945.0 / 16.0_f64)
            .mul_add(u, -(105.0 / 8.0))
            .mul_add(u, 15.0 / 4.0)
            .mul_add(u, -1.5)
            .mul_add(u, 1.0);
        -SQRT_PI_INV * u * poly
    } else {
        (2.0 * x).mul_add(erfcx(x), -FRAC_2_SQRT_PI)
    }
}

/// Exact second derivative $\frac{d^2}{dx^2}\operatorname{erfcx}(x)$.
///
/// Uses a 5-term asymptotic expansion for $x > 20$ to preserve full `f64`
/// relative accuracy arbitrarily far into the tail ($x \to +\infty$).
#[inline]
pub fn erfcx_deriv2(x: f64) -> f64 {
    if x > 20.0 {
        let u = 1.0 / (x * x);
        // erfcx''(x) = 2/(sqrt(pi)*x^3) * (1 - 3 u + 45/4 u^2 - 105/2 u^3 + 4725/16 u^4)
        let poly = (4725.0 / 16.0_f64)
            .mul_add(u, -52.5)
            .mul_add(u, 11.25)
            .mul_add(u, -3.0)
            .mul_add(u, 1.0);
        FRAC_2_SQRT_PI * (u / x) * poly
    } else {
        let g0 = erfcx(x);
        let g1 = (2.0 * x).mul_add(g0, -FRAC_2_SQRT_PI);
        (2.0 * x).mul_add(g1, 2.0 * g0)
    }
}

/// Complex Faddeeva function $w(z) = e^{-z^2}\operatorname{erfc}(-i z) = V(x, y) + i L(x, y)$
/// for $z = x + i y$.
///
/// Uses the half-shifted Poisson–Cauchy contour representation ($h = 0.5$,
/// truncation error $O(e^{-4\pi^2}) \approx 7 \times 10^{-18}$) for $|x| + y < 7$
/// and a 24-level Laplace continued fraction for $|x| + y \ge 7$, achieving
/// $\sim 15$ decimal digits across the entire complex plane with zero lookup tables.
///
/// Powers exact Voigt line shapes ($V(x, y) = \operatorname{Re}[w(z)]$) and their
/// analytical derivatives via $w'(z) = \frac{2i}{\sqrt{\pi}} - 2z\,w(z)$.
pub fn faddeeva_w(x: f64, y: f64) -> (f64, f64) {
    if x.is_nan() || y.is_nan() {
        return (f64::NAN, f64::NAN);
    }
    if y < 0.0 {
        let (re, im) = faddeeva_w(-x, -y);
        // w(z) = 2 exp(-z^2) - w(-z); for z = x + i y: -z^2 = (y^2 - x^2) - i(2xy)
        let e = y.mul_add(y, -x * x).exp();
        let (s, c) = (-2.0 * x * y).sin_cos();
        return ((2.0 * e).mul_add(c, -re), (2.0 * e).mul_add(s, -im));
    }

    let ax = x.abs();
    if ax + y >= 7.0 {
        // 24-term Laplace continued fraction: w(z) = (i / sqrt(pi)) / (z - (1/2) / (z - ...))
        let (mut dr, mut di) = (ax, y);
        for k in (1..=24).rev() {
            let half_k = 0.5 * f64::from(k);
            let norm2 = dr.mul_add(dr, di * di);
            dr = ax - half_k * dr / norm2;
            di = y + half_k * di / norm2;
        }
        let norm2 = dr.mul_add(dr, di * di);
        let mut re = SQRT_PI_INV * di / norm2;
        let mut im = SQRT_PI_INV * dr / norm2;
        // At y == 0, Re[w(x)] = exp(-x^2) exactly (continued fraction real part is 0)
        if y == 0.0 {
            re = (-ax * ax).exp();
        }
        if x < 0.0 {
            im = -im;
        }
        return (re, im);
    }

    // Half-shifted Poisson-Cauchy sum with grid spacing h = 0.5:
    // w(z) = (i*h/pi) * sum_n exp(-t_n^2) / (x - t_n + i*y) + 2*exp(-z^2) / (1 + exp(2*pi*y/h))
    // where t_n = x + (n + 0.5)*h, so x - t_n = -(n + 0.5)*h.
    const H: f64 = 0.5;
    const H_OVER_PI: f64 = H / std::f64::consts::PI;
    const TWO_PI_OVER_H: f64 = 2.0 * std::f64::consts::PI / H;

    let n_min = ((-6.8 - x) / H).floor() as i32 - 1;
    let n_max = ((6.8 - x) / H).ceil() as i32 + 1;

    let mut sum_re = 0.0_f64;
    let mut sum_im = 0.0_f64;
    for n in n_min..=n_max {
        let u = (f64::from(n) + 0.5) * H; // t_n - x
        let t = x + u;
        let w_gauss = (-t * t).exp();
        // i / (-u + i*y) = (y - i*u) / (u^2 + y^2)
        let denom = u.mul_add(u, y * y);
        let factor = w_gauss / denom;
        sum_re = factor.mul_add(y, sum_re);
        sum_im = factor.mul_add(-u, sum_im);
    }
    sum_re *= H_OVER_PI;
    sum_im *= H_OVER_PI;

    // Pole residue term: 2 * exp((y^2 - x^2) - i*2*x*y) / (1 + exp(2*pi*y/h))
    // Multiply numerator and denominator by exp(-2*pi*y/h) so exponent y^2 - 2*pi*y/h <= 0 for y <= 4*pi.
    let alpha = TWO_PI_OVER_H * y;
    let res_mag = 2.0 * (y.mul_add(y, -x * x) - alpha).exp() / (1.0 + (-alpha).exp());
    let (sin_2xy, cos_2xy) = (-2.0 * x * y).sin_cos();

    (
        res_mag.mul_add(cos_2xy, sum_re),
        res_mag.mul_add(sin_2xy, sum_im),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erf_erfc_erfcx_match_reference_values() {
        assert!(erf(0.0).abs() < 1e-15);
        assert!((erfc(0.0) - 1.0).abs() < 1e-15);
        assert!((erfcx(0.0) - 1.0).abs() < 1e-15);

        // Reference values from Abramowitz & Stegun / MPFR (16 digits)
        assert!((erf(0.5) - 0.520_499_877_813_046_5).abs() < 1e-14);
        assert!((erf(1.0) - 0.842_700_792_949_714_9).abs() < 1e-14);
        assert!((erf(-1.0) + 0.842_700_792_949_714_9).abs() < 1e-14);
        assert!((erfc(2.0) - 0.004_677_734_981_047_266).abs() < 1e-15);
        assert!((erfc(5.0) - 1.537_459_794_428_035e-12).abs() < 1e-24);

        // Large positive x: erfcx(x) ~ 1 / (sqrt(pi) * x) without overflow
        let x_big = 1000.0;
        let expected = 1.0 / (std::f64::consts::PI.sqrt() * x_big);
        assert!((erfcx(x_big) - expected).abs() / expected < 1e-5);
        assert!(erfcx(1e8).is_finite());

        // Negative x identity: erfcx(-x) = 2*exp(x^2) - erfcx(x)
        let x_neg = -1.5_f64;
        let expected_neg = (x_neg * x_neg).exp() * erfc(x_neg);
        assert!((erfcx(x_neg) - expected_neg).abs() / expected_neg < 1e-14);

        // Large-x erfcx_deriv & erfcx_deriv2 asymptotic accuracy (no cancellation at x = 1e5!)
        let x_tail = 1.0e5_f64;
        let d1_ref = -1.0 / (std::f64::consts::PI.sqrt() * x_tail * x_tail);
        let d2_ref = 2.0 / (std::f64::consts::PI.sqrt() * x_tail * x_tail * x_tail);
        assert!((erfcx_deriv(x_tail) - d1_ref).abs() / d1_ref.abs() < 1e-9);
        assert!((erfcx_deriv2(x_tail) - d2_ref).abs() / d2_ref.abs() < 1e-9);

        // Continuity across x = 20.0 switchover
        let d1_lo = erfcx_deriv(19.999_999);
        let d1_hi = erfcx_deriv(20.000_001);
        assert!((d1_hi - d1_lo).abs() / d1_lo.abs() < 1e-6);

        // Faddeeva w(z) checks: w(i*y) = erfcx(y) + 0i, w(x + 0i) = exp(-x^2) + i*(2/sqrt(pi))*Dawson(x)
        for &yv in &[0.0_f64, 0.25, 1.5, 4.0, 9.5] {
            let (wr, wi) = faddeeva_w(0.0, yv);
            assert!((wr - erfcx(yv)).abs() < 1e-13, "y={yv}: wr={wr} vs {}", erfcx(yv));
            assert!(wi.abs() < 1e-14);
        }
        // Dawson(1.0) = 0.5380795069127684 -> Im[w(1.0)] = (2/sqrt(pi))*D(1) = 0.6071577058413937
        let (wr1, wi1) = faddeeva_w(1.0, 0.0);
        assert!((wr1 - (-1.0_f64).exp()).abs() < 1e-14);
        assert!((wi1 - 0.607_157_705_841_393_7).abs() < 1e-13, "wi1={wi1}");
        // Continuity across |x| + y = 7.0 boundary
        let (r_in, i_in) = faddeeva_w(4.5 - 1e-7, 2.5);
        let (r_out, i_out) = faddeeva_w(4.5 + 1e-7, 2.5);
        assert!((r_out - r_in).abs() < 1e-7 && (i_out - i_in).abs() < 1e-7);

        // Exact libm delegation including IEEE-754 subnormal erfc tail (26.55..27.2) and +-inf
        assert!(erfc(27.0) > 0.0, "erfc(27.0) should preserve IEEE-754 subnormal tail");
        assert_eq!(erf(f64::INFINITY), 1.0);
        assert_eq!(erf(f64::NEG_INFINITY), -1.0);
        assert_eq!(erfc(f64::INFINITY), 0.0);
        assert_eq!(erfc(f64::NEG_INFINITY), 2.0);
        for &xv in &[-27.0_f64, -3.5, -0.25, -0.0, 0.0, 1e-300, 0.25, 1.75, 8.0, 27.0] {
            assert_eq!(erf(xv).to_bits(), libm::erf(xv).to_bits());
            assert_eq!(erfc(xv).to_bits(), libm::erfc(xv).to_bits());
        }
    }
}
