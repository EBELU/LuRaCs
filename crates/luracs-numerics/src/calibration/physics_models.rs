//! Numerical approximations for detector efficiency and energy resolution.
//!
//! Each family exposes a signature enum ([`EfficiencySignature`],
//! [`ResolutionSignature`]) whose [`std::fmt::Display`] and [`std::str::FromStr`]
//! representations round-trip the XML serialization string (e.g.
//! `"{}*EXP(-{}*E)"`).
//!
//! All lookup results share the uniform [`EvalFn`] function-pointer signature
//! regardless of parameter count:
//!
//! ```
//! use luracs_numerics::calibration::physics_models::efficiency::{self, EfficiencySignature};
//!
//! let f = efficiency::lookup(EfficiencySignature::ExpPoly);
//! let eff = f(661.7, &[-1.2, 0.35, -0.18, 0.012])?;
//! assert!(eff > 0.0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Note: parameter counts are validated on every [`EvalFn`] call.

use thiserror::Error;

/// Error returned when an evaluation function receives the wrong number of parameters.
#[derive(Debug, Error)]
#[error("{fname}: expected {expected} parameters, got {got}")]
pub struct WrongParamCount {
    /// Name of the evaluated physics model function.
    pub fname: &'static str,
    /// Exact number of parameters required by the model.
    pub expected: usize,
    /// Actual number of parameters passed by the caller.
    pub got: usize,
}

/// Error returned when parsing an unrecognized model signature string.
#[derive(Debug, Error)]
#[error("unknown function signature: {0:?}")]
pub struct UnknownSignature(
    /// The unrecognized signature string.
    pub String,
);

/// Common return type for every physics model evaluation function.
pub type EvalResult = Result<f64, WrongParamCount>;

/// Common function-pointer type returned by signature lookup tables.
pub type EvalFn = fn(f64, &[f64]) -> EvalResult;

/// Detector efficiency model functions and XML signatures.
pub mod efficiency {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// Evaluates exponential attenuation efficiency `C0 * exp(-C1 * E)` at energy `e` (keV).
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 2`.
    pub fn exp_atten(e: f64, params: &[f64]) -> EvalResult {
        if params.len() != 2 {
            return Err(WrongParamCount {
                fname: "exp_atten",
                expected: 2,
                got: params.len(),
            });
        }
        let (c0, c1) = (params[0], params[1]);
        Ok(c0 * (-c1 * e).exp())
    }

    /// Evaluates cubic log-polynomial efficiency `exp(A + B*ln(E) + C*ln(E)^2 + D*ln(E)^3)` at energy `e` (keV).
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 4`.
    pub fn exp_polynomial(e: f64, params: &[f64]) -> EvalResult {
        if params.len() != 4 {
            return Err(WrongParamCount {
                fname: "exp_polynomial",
                expected: 4,
                got: params.len(),
            });
        }
        let (a, b, c, d) = (params[0], params[1], params[2], params[3]);
        let ln_e = e.ln();
        let ln_e2 = ln_e * ln_e;
        let ln_e3 = ln_e2 * ln_e;
        Ok(f64::mul_add(d, ln_e3, f64::mul_add(c, ln_e2, f64::mul_add(b, ln_e, a))).exp())
    }

    /// Supported analytical detector efficiency model signatures.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum EfficiencySignature {
        /// Two-parameter exponential attenuation: `C0 * exp(-C1 * E)`.
        ExpAtten,
        /// Four-parameter cubic polynomial in `ln(E)` inside `exp(...)`.
        ExpPoly,
    }

    impl EfficiencySignature {
        /// Returns the canonical signature string used in XML serialization.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::ExpAtten => "{}*EXP(-{}*E)",
                Self::ExpPoly => "EXP({}+{}*LOG(E)+{}*LOG(E)^2+{}*LOG(E)^3)",
            }
        }

        /// Returns the number of scalar parameters required by this model.
        pub const fn expected_params(self) -> usize {
            match self {
                Self::ExpAtten => 2,
                Self::ExpPoly => 4,
            }
        }

        /// All supported efficiency model signatures.
        pub const ALL: &'static [Self] = &[Self::ExpAtten, Self::ExpPoly];
    }

    impl std::fmt::Display for EfficiencySignature {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.as_str())
        }
    }

    impl std::str::FromStr for EfficiencySignature {
        type Err = UnknownSignature;

        fn from_str(s: &str) -> Result<Self, Self::Err> {
            match s.trim() {
                "{}*EXP(-{}*E)" => Ok(Self::ExpAtten),
                "EXP({}+{}*LOG(E)+{}*LOG(E)^2+{}*LOG(E)^3)" => Ok(Self::ExpPoly),
                other => Err(UnknownSignature(other.to_string())),
            }
        }
    }

    /// Returns the [`EvalFn`] implementing `sig`.
    pub fn lookup(sig: EfficiencySignature) -> EvalFn {
        match sig {
            EfficiencySignature::ExpAtten => exp_atten,
            EfficiencySignature::ExpPoly => exp_polynomial,
        }
    }
}

/// Detector energy-resolution model functions and XML signatures.
pub mod resolution {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// Evaluates inverse-square-root energy resolution `a / sqrt(E)` at energy `e` (keV).
    ///
    /// Direct scalar entry point for callers that do not dispatch through [`lookup`].
    pub fn value(e: f64, a: f64) -> f64 {
        a / e.sqrt()
    }

    /// Evaluates `a / sqrt(E)` using a 1-element parameter slice matching [`EvalFn`].
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 1`.
    pub fn from_slice(e: f64, params: &[f64]) -> EvalResult {
        if params.len() != 1 {
            return Err(WrongParamCount {
                fname: "resolution",
                expected: 1,
                got: params.len(),
            });
        }
        Ok(value(e, params[0]))
    }

    /// Supported analytical detector energy-resolution model signatures.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum ResolutionSignature {
        /// One-parameter inverse-square-root model: `k / sqrt(E)`.
        KOverSqrtE,
    }

    impl ResolutionSignature {
        /// Returns the canonical signature string used in XML serialization.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::KOverSqrtE => "{}/SQRT(E)",
            }
        }

        /// Returns the number of scalar parameters required by this model.
        pub const fn expected_params(self) -> usize {
            match self {
                Self::KOverSqrtE => 1,
            }
        }

        /// All supported resolution model signatures.
        pub const ALL: &'static [Self] = &[Self::KOverSqrtE];
    }

    impl std::fmt::Display for ResolutionSignature {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.as_str())
        }
    }

    impl std::str::FromStr for ResolutionSignature {
        type Err = UnknownSignature;

        fn from_str(s: &str) -> Result<Self, Self::Err> {
            match s.trim() {
                "{}/SQRT(E)" => Ok(Self::KOverSqrtE),
                other => Err(UnknownSignature(other.to_string())),
            }
        }
    }

    /// Returns the [`EvalFn`] implementing `sig`.
    pub fn lookup(sig: ResolutionSignature) -> EvalFn {
        match sig {
            ResolutionSignature::KOverSqrtE => from_slice,
        }
    }
}

pub use efficiency::EfficiencySignature;
pub use resolution::ResolutionSignature;

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn test_efficiency_and_resolution_models() {
        // EfficiencySignature
        for &sig in EfficiencySignature::ALL {
            let s = sig.to_string();
            assert_eq!(EfficiencySignature::from_str(&s).unwrap(), sig);
            assert!(sig.expected_params() > 0);
        }
        assert!(EfficiencySignature::from_str("unknown").is_err());

        let f_atten = efficiency::lookup(EfficiencySignature::ExpAtten);
        assert!((f_atten(10.0, &[2.0, 0.0]).unwrap() - 2.0).abs() < 1e-12);
        assert!(f_atten(10.0, &[2.0]).is_err());

        let f_poly = efficiency::lookup(EfficiencySignature::ExpPoly);
        assert!((f_poly(1.0, &[0.0, 1.0, 2.0, 3.0]).unwrap() - 1.0).abs() < 1e-12);
        assert!(f_poly(1.0, &[0.0]).is_err());

        // ResolutionSignature
        for &sig in ResolutionSignature::ALL {
            let s = sig.to_string();
            assert_eq!(ResolutionSignature::from_str(&s).unwrap(), sig);
            assert_eq!(sig.expected_params(), 1);
        }
        assert!(ResolutionSignature::from_str("unknown").is_err());

        let f_res = resolution::lookup(ResolutionSignature::KOverSqrtE);
        assert!((f_res(100.0, &[50.0]).unwrap() - 5.0).abs() < 1e-12);
        assert!(f_res(100.0, &[]).is_err());
    }
}
