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

/// Parametric detector efficiency models.
pub mod efficiency {
    use serde::{Deserialize, Serialize};

    use super::{EvalFn, EvalResult, UnknownSignature, WrongParamCount};

    /// Supported parametric efficiency curve forms.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum EfficiencySignature {
        /// Two-parameter exponential attenuation: `C0 * exp(-C1 * E)`.
        ExpAtten,
        /// Four-parameter log-polynomial: `exp(A + B*ln(E) + C*ln(E)^2 + D*ln(E)^3)`.
        ExpPoly,
    }

    impl EfficiencySignature {
        /// All supported efficiency curve signatures.
        pub const ALL: &'static [Self] = &[Self::ExpAtten, Self::ExpPoly];

        /// Returns the canonical signature string used in XML serialization.
        #[must_use]
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::ExpAtten => "{}*EXP(-{}*E)",
                Self::ExpPoly => "EXP({}+{}*LOG(E)+{}*LOG(E)^2+{}*LOG(E)^3)",
            }
        }

        /// Returns the number of scalar parameters required by this signature.
        #[must_use]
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
                other => Err(UnknownSignature(other.to_owned())),
            }
        }
    }

    /// Evaluates exponential attenuation `C0 * exp(-C1 * E)` at `energy_kev` (`keV`).
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 2`.
    pub fn exp_atten(energy_kev: f64, params: &[f64]) -> EvalResult {
        let &[c0, c1] = params else {
            return Err(WrongParamCount {
                expected: 2,
                fname: "exp_atten",
                got: params.len(),
            });
        };
        Ok(c0 * (-c1 * energy_kev).exp())
    }

    /// Evaluates `exp(C0 + C1*ln(E) + C2*ln(E)^2 + C3*ln(E)^3)` at `energy_kev` (`keV`).
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 4`.
    pub fn exp_polynomial(energy_kev: f64, params: &[f64]) -> EvalResult {
        let &[c0, c1, c2, c3] = params else {
            return Err(WrongParamCount {
                expected: 4,
                fname: "exp_polynomial",
                got: params.len(),
            });
        };
        let ln_e = energy_kev.ln();
        let ln_e2 = ln_e * ln_e;
        let ln_e3 = ln_e2 * ln_e;
        Ok(f64::mul_add(
            c3,
            ln_e3,
            f64::mul_add(c2, ln_e2, f64::mul_add(c1, ln_e, c0)),
        )
        .exp())
    }

    /// Returns the evaluation function pointer for `sig`.
    #[must_use]
    pub fn lookup(sig: EfficiencySignature) -> EvalFn {
        match sig {
            EfficiencySignature::ExpAtten => exp_atten,
            EfficiencySignature::ExpPoly => exp_polynomial,
        }
    }
}

/// Parametric detector energy-resolution models.
pub mod resolution {
    use serde::{Deserialize, Serialize};

    use super::{EvalFn, EvalResult, UnknownSignature, WrongParamCount};

    /// Supported parametric energy-resolution curve forms.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum ResolutionSignature {
        /// One-parameter inverse square-root model: `a / sqrt(E)`.
        KOverSqrtE,
    }

    impl ResolutionSignature {
        /// All supported resolution curve signatures.
        pub const ALL: &'static [Self] = &[Self::KOverSqrtE];

        /// Returns the canonical signature string used in XML serialization.
        #[must_use]
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::KOverSqrtE => "{}/SQRT(E)",
            }
        }

        /// Returns the number of scalar parameters required by this signature.
        #[must_use]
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
                other => Err(UnknownSignature(other.to_owned())),
            }
        }
    }

    /// Evaluates energy resolution `a / sqrt(E)` from a single-element parameter slice.
    ///
    /// # Errors
    ///
    /// Returns [`WrongParamCount`] if `params.len() != 1`.
    pub fn from_slice(energy_kev: f64, params: &[f64]) -> EvalResult {
        let &[scale] = params else {
            return Err(WrongParamCount {
                expected: 1,
                fname: "resolution",
                got: params.len(),
            });
        };
        Ok(value(energy_kev, scale))
    }

    /// Returns the evaluation function pointer for `sig`.
    #[must_use]
    pub fn lookup(sig: ResolutionSignature) -> EvalFn {
        match sig {
            ResolutionSignature::KOverSqrtE => from_slice,
        }
    }

    /// Evaluates energy resolution `scale / sqrt(energy_kev)` directly for scalar `scale`.
    #[must_use]
    pub fn value(energy_kev: f64, scale: f64) -> f64 {
        scale / energy_kev.sqrt()
    }
}

pub use efficiency::EfficiencySignature;
pub use resolution::ResolutionSignature;
use thiserror::Error;

/// Common function-pointer type for parametric detector model evaluation.
pub type EvalFn = fn(f64, &[f64]) -> EvalResult;

/// Common return type for every model evaluation function.
pub type EvalResult = Result<f64, WrongParamCount>;

/// Error returned when parsing an unrecognized model signature string.
#[derive(Debug, Error)]
#[error("unknown function signature: {0:?}")]
pub struct UnknownSignature(pub String);

/// Error returned when an evaluation function receives the wrong number of parameters.
#[derive(Debug, Clone, Copy, Error)]
#[error("{fname}: expected {expected} parameters, got {got}")]
pub struct WrongParamCount {
    /// Required parameter count for the model.
    pub expected: usize,
    /// Name of the evaluation function that rejected the slice.
    pub fname: &'static str,
    /// Actual length of the supplied parameter slice.
    pub got: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn efficiency_and_resolution_models() {
        // EfficiencySignature
        for &sig in EfficiencySignature::ALL {
            let text = sig.to_string();
            assert_eq!(text.parse::<EfficiencySignature>().unwrap(), sig);
            assert!(sig.expected_params() > 0);
        }
        drop("unknown".parse::<EfficiencySignature>().unwrap_err());

        let f_atten = efficiency::lookup(EfficiencySignature::ExpAtten);
        assert!((f_atten(10.0, &[2.0_f64, 0.0_f64]).unwrap() - 2.0).abs() < 1e-12_f64);
        let _ = f_atten(10.0, &[2.0_f64]).unwrap_err();

        let f_poly = efficiency::lookup(EfficiencySignature::ExpPoly);
        assert!(
            (f_poly(1.0, &[0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64]).unwrap() - 1.0).abs() < 1e-12_f64
        );
        let _ = f_poly(1.0, &[0.0_f64]).unwrap_err();

        // ResolutionSignature
        for &sig in ResolutionSignature::ALL {
            let text = sig.to_string();
            assert_eq!(text.parse::<ResolutionSignature>().unwrap(), sig);
            assert_eq!(sig.expected_params(), 1);
        }
        drop("unknown".parse::<ResolutionSignature>().unwrap_err());

        let f_res = resolution::lookup(ResolutionSignature::KOverSqrtE);
        assert!((f_res(100.0, &[50.0_f64]).unwrap() - 5.0).abs() < 1e-12_f64);
        let _ = f_res(100.0, &[]).unwrap_err();
    }
}
