//! Pure-Rust high-precision special functions (`erf`, `erfc`, `erfcx`).
//!
//! Implements W. J. Cody's (1969) piecewise rational Chebyshev approximations
//! (`Math. Comp.` 23, 631–637), achieving ~15–16 decimal digits (`< 2 ULP`)
//! across the full IEEE-754 `f64` range with zero external C/FFI dependencies.

#![expect(
    clippy::excessive_precision,
    reason = "Preserve Cody (1969) published rational Chebyshev coefficients verbatim"
)]

use std::f64::consts::FRAC_2_SQRT_PI;

const THRESH: f64 = 0.46875;
const SQRT_PI_INV: f64 = 0.564_189_583_547_756_3; // 1 / sqrt(pi)
const X_INF: f64 = 26.543; // erfc(x) underflows f64 beyond ~26.54
const X_NEG: f64 = -26.628; // erfcx(x) overflows f64 below ~-26.63

// Rational Chebyshev coefficients for |x| <= 0.46875
const A: [f64; 5] = [
    3.161_123_743_870_565_6e00,
    1.138_641_541_510_501_6e02,
    3.774_852_376_853_020_2e02,
    3.209_377_589_138_469_5e03,
    1.857_777_061_846_031_5e-01,
];
const B: [f64; 4] = [
    2.360_129_095_234_412_1e01,
    2.440_246_379_344_441_7e02,
    1.282_616_526_077_372_3e03,
    2.844_236_833_439_170_6e03,
];

// Rational Chebyshev coefficients for 0.46875 < |x| <= 4.0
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

// Rational Chebyshev coefficients for |x| > 4.0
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

/// Cody core evaluation: `jint = 0 => erf(x)`, `1 => erfc(x)`, `2 => erfcx(x)`.
#[inline]
fn calerf(arg: f64, jint: u8) -> f64 {
    if arg.is_nan() {
        return f64::NAN;
    }
    let y = arg.abs();

    if y <= THRESH {
        let ysq = if y > f64::EPSILON * 0.5 { y * y } else { 0.0 };
        let mut xnum = A[4] * ysq;
        let mut xden = ysq;
        for i in 0..3 {
            xnum = (xnum + A[i]) * ysq;
            xden = (xden + B[i]) * ysq;
        }
        let mut res = arg * (xnum + A[3]) / (xden + B[3]);
        if jint != 0 {
            res = 1.0 - res;
        }
        if jint == 2 {
            res *= (y * y).exp();
        }
        return res;
    }

    let mut res = if y <= 4.0 {
        let mut xnum = C[8] * y;
        let mut xden = y;
        for i in 0..7 {
            xnum = (xnum + C[i]) * y;
            xden = (xden + D[i]) * y;
        }
        let mut r = (xnum + C[7]) / (xden + D[7]);
        if jint != 2 {
            // Split y into exact 1/16ths to avoid catastrophic precision loss in exp(-y^2)
            let ysq = (y * 16.0).trunc() / 16.0;
            let del = (y - ysq) * (y + ysq);
            r *= (-ysq * ysq).exp() * (-del).exp();
        }
        r
    } else {
        let mut r = 0.0;
        if y < X_INF || jint == 2 {
            let ysq = 1.0 / (y * y);
            let mut xnum = P[5] * ysq;
            let mut xden = ysq;
            for i in 0..4 {
                xnum = (xnum + P[i]) * ysq;
                xden = (xden + Q[i]) * ysq;
            }
            r = ysq * (xnum + P[4]) / (xden + Q[4]);
            r = (SQRT_PI_INV - r) / y;
            if jint != 2 {
                let ysq_s = (y * 16.0).trunc() / 16.0;
                let del = (y - ysq_s) * (y + ysq_s);
                r *= (-ysq_s * ysq_s).exp() * (-del).exp();
            }
        }
        r
    };

    match jint {
        0 => {
            res = (0.5 - res) + 0.5;
            if arg < 0.0 {
                res = -res;
            }
        }
        1 => {
            if arg < 0.0 {
                res = 2.0 - res;
            }
        }
        _ => {
            if arg < 0.0 {
                if arg < X_NEG {
                    return f64::INFINITY;
                }
                let ysq = (arg * 16.0).trunc() / 16.0;
                let del = (arg - ysq) * (arg + ysq);
                let exp_pos = (ysq * ysq).exp() * del.exp();
                res = (exp_pos + exp_pos) - res;
            }
        }
    }

    res
}

/// Gauss error function $\operatorname{erf}(x) = \frac{2}{\sqrt{\pi}} \int_0^x e^{-t^2}\,dt$.
#[inline]
pub fn erf(x: f64) -> f64 {
    calerf(x, 0)
}

/// Complementary error function $\operatorname{erfc}(x) = 1 - \operatorname{erf}(x)$.
#[inline]
pub fn erfc(x: f64) -> f64 {
    calerf(x, 1)
}

/// Scaled complementary error function $\operatorname{erfcx}(x) = e^{x^2}\operatorname{erfc}(x)$.
///
/// Remains finite and bounded in $(0, 1]$ for all $x \ge 0$, avoiding
/// $\infty \cdot 0 = \text{NaN}$ overflow in Bortel / EMG peak shapes.
#[inline]
pub fn erfcx(x: f64) -> f64 {
    calerf(x, 2)
}

/// Exact derivative $\frac{d}{dx}\operatorname{erf}(x) = \frac{2}{\sqrt{\pi}} e^{-x^2}$.
#[inline]
pub fn erf_deriv(x: f64) -> f64 {
    FRAC_2_SQRT_PI * (-x * x).exp()
}

/// Exact derivative $\frac{d}{dx}\operatorname{erfcx}(x) = 2x\,\operatorname{erfcx}(x) - \frac{2}{\sqrt{\pi}}$.
#[inline]
pub fn erfcx_deriv(x: f64) -> f64 {
    (2.0 * x).mul_add(erfcx(x), -FRAC_2_SQRT_PI)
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
    }
}
