//! Parametric models for detector efficiency and energy resolution.
//!
//! Each family defines a signature enum ([`EfficiencySignature`], [`ResolutionSignature`])
//! whose `Display` / `FromStr` representation matches the XML serialization form
//! (e.g., `"{}*EXP(-{}*E)"`). Lookup functions return a uniform [`EvalFn`] pointer
//! regardless of parameter arity.
//!
//! # Examples
//!
//! ```
//! use luracs_numerics::calibration::physics_models::{EfficiencySignature, efficiency};
//!
//! let f = efficiency::lookup(EfficiencySignature::ExpPoly);
//! let eff = f(661.7, &[-2.0, -0.5, 0.0, 0.0])?;
//! assert!(eff > 0.0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use thiserror::Error;

pub use efficiency::EfficiencySignature;
pub use resolution::ResolutionSignature;

/// Common function-pointer type for parametric detector model evaluation.
pub type EvalFn = fn(f64, &[f64]) -> EvalResult;

/// Common return type for every model evaluation function.
pub type EvalResult = Result<f64, WrongParamCount>;

/// Error returned when parsing an unrecognized model signature string.
#[derive(Debug, Error)]
#[error("unknown function signature: {0:?}")]
pub struct UnknownSignature(pub String);

/// Error returned when an evaluation function receives the wrong number of parameters.
#[derive(Debug, Error)]
#[error("{fname}: expected {expected} parameters, got {got}")]
pub struct WrongParamCount {
    /// Name of the evaluation function that rejected the slice.
    pub fname: &'static str,
    /// Required parameter count for the model.
    pub expected: usize,
    /// Actual length of the supplied parameter slice.
    pub got: usize,
}

/// Parametric detector efficiency models.
pub mod efficiency {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// Supported parametric efficiency curve forms.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum EfficiencySignature {
        /// Two-parameter exponential attenuation: `C0 * exp(-C1 * E)`.
        ExpAtten,
        /// Four-parameter log-polynomial: `exp(A + B*ln(E) + C*ln(E)^2 + D*ln(E)^3)`.
        ExpPoly,
    }

    /// Evaluates exponential attenuation `C0 * exp(-C1 * E)` at energy `e` (`keV`).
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

    /// Evaluates `exp(A + B*ln(E) + C*ln(E)^2 + D*ln(E)^3)` at energy `e` (`keV`).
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

    /// Returns the evaluation function pointer for `sig`.
    pub fn lookup(sig: EfficiencySignature) -> EvalFn {
        match sig {
            EfficiencySignature::ExpAtten => exp_atten,
            EfficiencySignature::ExpPoly => exp_polynomial,
        }
    }

    impl EfficiencySignature {
        /// All supported efficiency curve signatures.
        pub const ALL: &'static [Self] = &[Self::ExpAtten, Self::ExpPoly];

        /// Returns the canonical signature string used in XML serialization.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::ExpAtten => "{}*EXP(-{}*E)",
                Self::ExpPoly => "EXP({}+{}*LOG(E)+{}*LOG(E)^2+{}*LOG(E)^3)",
            }
        }

        /// Returns the number of scalar parameters required by this signature.
        pub const fn expected_params(self) -> usize {
            match self {
                Self::ExpAtten => 2,
                Self::ExpPoly => 4,
            }
        }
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
}

/// Parametric detector energy-resolution models.
pub mod resolution {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// Supported parametric energy-resolution curve forms.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum ResolutionSignature {
        /// One-parameter inverse square-root model: `a / sqrt(E)`.
        KOverSqrtE,
    }

    /// Evaluates energy resolution `a / sqrt(E)` from a single-element parameter slice.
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

    /// Returns the evaluation function pointer for `sig`.
    pub fn lookup(sig: ResolutionSignature) -> EvalFn {
        match sig {
            ResolutionSignature::KOverSqrtE => from_slice,
        }
    }

    /// Evaluates energy resolution `a / sqrt(e)` directly for scalar parameter `a`.
    pub fn value(e: f64, a: f64) -> f64 {
        a / e.sqrt()
    }

    impl ResolutionSignature {
        /// All supported resolution curve signatures.
        pub const ALL: &'static [Self] = &[Self::KOverSqrtE];

        /// Returns the canonical signature string used in XML serialization.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::KOverSqrtE => "{}/SQRT(E)",
            }
        }

        /// Returns the number of scalar parameters required by this signature.
        pub const fn expected_params(self) -> usize {
            match self {
                Self::KOverSqrtE => 1,
            }
        }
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
}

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
