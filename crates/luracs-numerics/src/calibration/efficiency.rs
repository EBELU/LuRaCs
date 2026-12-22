//! Analytic detector intrinsic peak-efficiency calculation with uncertainty propagation.

use std::ops::{Div, Mul};

use crate::quantity::{Quantity, Unit};

/// Computes the intrinsic full-energy peak efficiency of a detector.
///
/// Evaluates `eff = cps / (activity * yield * solid_angle)` where
/// `solid_angle = area / (4 * pi * d^2)`, propagating correlated uncertainties
/// through [`Quantity`].
///
/// Expected units: `activity_bq` in `Bq`, `source_detector_distance_cm` in `cm`,
/// `emission_yield` dimensionless, `detector_area_cm2` in `cm²`, and `cps` in `counts/s`.
#[must_use]
pub fn u_intrinsic_efficiency(
    activity_bq: &Quantity,
    source_detector_distance_cm: &Quantity,
    emission_yield: &Quantity,
    detector_area_cm2: &Quantity,
    cps: &Quantity,
) -> Quantity {
    let four_pi = Quantity::new(4.0 * std::f64::consts::PI, 0.0, Unit::ONE);

    let d_squared = Mul::mul(source_detector_distance_cm, source_detector_distance_cm);
    let solid_angle = Div::div(detector_area_cm2, Mul::mul(d_squared, four_pi));
    Div::div(
        cps,
        Mul::mul(Mul::mul(activity_bq, emission_yield), solid_angle),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scalar(val: f64, unc: f64) -> Quantity {
        Quantity::new(val, unc, Unit::ONE)
    }

    #[test]
    fn u_intrinsic_efficiency_matches_analytical_formula() {
        // eff = cps / (activity * yield * (area / (4 * pi * d^2)))
        let activity = scalar(10_000.0, 100.0);
        let distance = scalar(10.0, 0.5);
        let yield_val = scalar(0.85, 0.01);
        let area = scalar(20.0, 0.0);
        let cps = scalar(12.0, 1.0);

        let eff = u_intrinsic_efficiency(&activity, &distance, &yield_val, &area, &cps);

        let expected_solid_angle = 20.0_f64 / (4.0_f64 * std::f64::consts::PI * 100.0_f64);
        let expected_mean = 12.0_f64 / (10_000.0_f64 * 0.85_f64 * expected_solid_angle);
        assert!((eff.value.mean() - expected_mean).abs() < 1e-9_f64);
        assert!(eff.value.std_dev() > 0.0_f64);
    }

    #[test]
    fn u_intrinsic_efficiency_zero_uncertainties_produces_zero_std_dev() {
        let eff = u_intrinsic_efficiency(
            &scalar(1000.0, 0.0),
            &scalar(5.0, 0.0),
            &scalar(1.0, 0.0),
            &scalar(std::f64::consts::PI * 100.0, 0.0), // solid angle = 1.0
            &scalar(250.0, 0.0),
        );

        assert!((eff.value.mean() - 0.25).abs() < 1e-12_f64);
        assert_eq!(eff.value.std_dev(), 0.0_f64);
    }
}
