//! A measured value with a first-order propagated uncertainty and a descriptive unit label.
//!
//! Arithmetic (`+ - * /`) is backed by [`ricemath_uncertain::Uncertain`], so it follows
//! GUM first-order propagation **with correlation tracking**: cloning a [`Quantity`]
//! keeps its identity, hence `d * d` has a relative uncertainty of `2 σ_d / d` and
//! `x - x` has none. Independent measurements are created with [`Quantity::new`].
//!
//! Units are descriptive labels only (no dimensional analysis or conversion); the
//! result of arithmetic is labelled [`Unit::ONE`].

use ricemath_uncertain::Uncertain;

macro_rules! impl_op {
    ($trait:ident, $method:ident) => {
        impl std::ops::$trait<&Quantity> for &Quantity {
            type Output = Quantity;
            fn $method(self, rhs: &Quantity) -> Quantity {
                Quantity::from_uncertain(std::ops::$trait::$method(&self.value.0, &rhs.value.0))
            }
        }
        impl std::ops::$trait<Quantity> for &Quantity {
            type Output = Quantity;
            fn $method(self, rhs: Quantity) -> Quantity {
                std::ops::$trait::$method(self, &rhs)
            }
        }
        impl std::ops::$trait<&Quantity> for Quantity {
            type Output = Quantity;
            fn $method(self, rhs: &Quantity) -> Quantity {
                std::ops::$trait::$method(&self, rhs)
            }
        }
        impl std::ops::$trait<Quantity> for Quantity {
            type Output = Quantity;
            fn $method(self, rhs: Quantity) -> Quantity {
                std::ops::$trait::$method(&self, &rhs)
            }
        }
    };
}

/// Value ± 1σ uncertainty with a unit label.
#[derive(Debug, Clone)]
pub struct Quantity {
    /// Descriptive unit label.
    pub unit: Unit,
    /// Nominal value and propagated uncertainty.
    pub value: Value,
}

/// Descriptive unit label attached to a [`Quantity`] (e.g. `"keV"`, `"cm"`, `"Bq.g^-1"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Unit(pub &'static str);

/// Nominal value and standard uncertainty of a [`Quantity`].
#[derive(Debug, Clone)]
pub struct Value(Uncertain);

impl Quantity {
    /// Creates an exact constant with zero uncertainty.
    #[must_use]
    pub fn exact(mean: f64, unit: Unit) -> Self {
        Self {
            unit,
            value: Value(Uncertain::exact(mean)),
        }
    }

    const fn from_uncertain(value: Uncertain) -> Self {
        Self {
            unit: Unit::ONE,
            value: Value(value),
        }
    }

    /// Creates an independent measurement `mean ± std_dev`.
    ///
    /// A negative `std_dev` is taken as its magnitude and a `NaN` value as `0.0`.
    #[must_use]
    pub fn new(mean: f64, std_dev: f64, unit: Unit) -> Self {
        let sigma = if std_dev.is_nan() {
            0.0_f64
        } else {
            std_dev.abs()
        };
        let value = Uncertain::new(mean, sigma).unwrap_or_else(|_| Uncertain::exact(mean));
        Self {
            unit,
            value: Value(value),
        }
    }
}

impl PartialEq for Quantity {
    fn eq(&self, other: &Self) -> bool {
        self.unit == other.unit
            && self.value.mean() == other.value.mean()
            && self.value.std_dev() == other.value.std_dev()
    }
}

impl Unit {
    /// Dimensionless or unlabelled unit.
    pub const ONE: Self = Self("");

    /// Returns the unit label text (empty for dimensionless quantities).
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.0
    }
}

impl Value {
    /// Returns the nominal best estimate.
    #[must_use]
    pub fn mean(&self) -> f64 {
        self.0.nominal()
    }

    /// Returns the 1σ standard uncertainty.
    #[must_use]
    pub fn std_dev(&self) -> f64 {
        self.0.std_dev()
    }

    /// Returns the underlying correlation-tracking [`Uncertain`] value.
    #[must_use]
    pub const fn uncertain(&self) -> &Uncertain {
        &self.0
    }
}

impl_op!(Add, add);
impl_op!(Sub, sub);
impl_op!(Mul, mul);
impl_op!(Div, div);

#[cfg(test)]
mod tests {
    use super::*;

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_self_subtraction_always_cancels_uncertainty(
                mean in -1e6_f64..1e6_f64,
                sigma in 0.0_f64..1e4_f64,
            ) {
                let val = Quantity::new(mean, sigma, Unit("keV"));
                let diff = std::ops::Sub::sub(&val, &val);
                prop_assert!((diff.value.mean()).abs() < 1e-12_f64);
                prop_assert_eq!(diff.value.std_dev().to_bits(), 0_u64);
            }

            #[test]
            fn prop_independent_addition_combines_in_quadrature(
                m1 in -1e5_f64..1e5_f64,
                s1 in 0.0_f64..1e3_f64,
                m2 in -1e5_f64..1e5_f64,
                s2 in 0.0_f64..1e3_f64,
            ) {
                let left = Quantity::new(m1, s1, Unit::ONE);
                let right = Quantity::new(m2, s2, Unit::ONE);
                let sum = std::ops::Add::add(&left, &right);
                prop_assert!((sum.value.mean() - (m1 + m2)).abs() <= 1e-9_f64 * (m1.abs() + m2.abs() + 1.0_f64));
                prop_assert!((sum.value.std_dev() - s1.hypot(s2)).abs() <= 1e-9_f64 * (s1 + s2 + 1.0_f64));
            }
        }
    }

    #[test]
    fn arithmetic_tracks_correlation() {
        let dist = Quantity::new(10.0, 0.5, Unit("cm"));
        // d * d: relative σ = 2 σ_d / d (fully correlated), not sqrt(2) σ_d / d.
        let dist_sq = &dist * &dist;
        assert!((dist_sq.value.mean() - 100.0).abs() < 1e-12_f64);
        assert!(f64::mul_add(100.0 * 2.0, -0.05, dist_sq.value.std_dev()).abs() < 1e-9_f64);
        // x - x cancels exactly.
        assert_eq!((&dist - &dist).value.std_dev(), 0.0_f64);
        // Independent inputs combine in quadrature.
        let left = Quantity::new(10.0, 0.5, Unit::ONE);
        let right = Quantity::new(3.0, 0.2, Unit::ONE);
        let prod = &left * &right;
        let expected = 30.0_f64 * (0.5_f64 / 10.0).hypot(0.2_f64 / 3.0);
        assert!((prod.value.std_dev() - expected).abs() < 1e-9_f64);
        // Owned / mixed operand forms compile and agree.
        let quot = left.clone() / right.clone();
        assert!((quot.value.mean() - 10.0 / 3.0).abs() < 1e-12_f64);
        assert_eq!(left.clone() + &right, &left + right.clone());
        assert_eq!(left.clone() - &right, &left - right);
        assert!((left.value.uncertain().nominal() - 10.0).abs() < 1e-12_f64);
        assert_eq!(
            Quantity::exact(5.0, Unit("keV")),
            Quantity::exact(5.0, Unit("keV"))
        );
        assert_ne!(
            Quantity::exact(5.0, Unit("keV")),
            Quantity::exact(5.0, Unit("MeV"))
        );
    }

    #[test]
    fn new_and_accessors() {
        let qty = Quantity::new(661.657, 0.003, Unit("keV"));
        assert!((qty.value.mean() - 661.657_f64).abs() < 1e-15_f64);
        assert!((qty.value.std_dev() - 0.003_f64).abs() < 1e-15_f64);
        assert_eq!(qty.unit.label(), "keV");
        assert!((Quantity::new(1.0, -0.5, Unit::ONE).value.std_dev() - 0.5_f64).abs() < 1e-15_f64);
        assert_eq!(
            Quantity::new(1.0, f64::NAN, Unit::ONE).value.std_dev(),
            0.0_f64
        );
        assert_eq!(Quantity::exact(2.0, Unit::ONE).value.std_dev(), 0.0_f64);
    }
}
