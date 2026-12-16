//! Helpers for working with [`luracs_numerics::Quantity`]: unit label constructors
//! and serde bridges.
//!
//! Each `Quantity` is serialized as `{ "mean": …, "std_dev": … }`; inter-variable
//! correlations are not persisted.

use luracs_numerics::Unit;

/// Returns the centimeter (`"cm"`) unit label.
pub const fn cm() -> Unit {
    Unit("cm")
}

/// Returns the dimensionless unit label ([`Unit::ONE`]).
pub const fn dimensionless() -> Unit {
    Unit::ONE
}

/// Returns the kiloelectronvolt (`"keV"`) unit label.
pub const fn kev() -> Unit {
    Unit("keV")
}

/// Returns the percent (`"%"`) unit label.
pub const fn percent() -> Unit {
    Unit("%")
}

/// Serde bridges for `Option<Quantity>` fields with fixed unit labels.
pub mod opt_quantity_serde {
    macro_rules! module_for_unit {
        ($name:ident, $unit_fn:path, $unit_label:literal) => {
            #[doc = concat!("Serde bridge for an `Option<Quantity>` measured in `", $unit_label, "`.")]
            pub mod $name {
                use luracs_numerics::Quantity;
                use serde::{Deserialize, Deserializer, Serialize, Serializer};

                #[doc = concat!("Serializes an optional `", $unit_label, "` [`Quantity`] as `{ mean, std_dev }` or `null`.")]
                ///
                /// # Errors
                ///
                /// Propagates any error returned by the underlying [`Serializer`].
                pub fn serialize<S>(v: &Option<Quantity>, s: S) -> Result<S::Ok, S::Error>
                where
                    S: Serializer,
                {
                    match v {
                        Some(q) => super::super::quantity_repr::Repr::from_quantity(q).serialize(s),
                        None => s.serialize_none(),
                    }
                }

                #[doc = concat!("Deserializes an optional `", $unit_label, "` [`Quantity`] from `{ mean, std_dev }` or `null`.")]
                ///
                /// # Errors
                ///
                /// Returns a deserializer error if the input is neither `null` nor a valid
                /// [`Repr`](super::super::quantity_repr::Repr) mapping.
                pub fn deserialize<'de, D>(d: D) -> Result<Option<Quantity>, D::Error>
                where
                    D: Deserializer<'de>,
                {
                    let opt = Option::<super::super::quantity_repr::Repr>::deserialize(d)?;
                    Ok(opt.map(|r| r.into_quantity($unit_fn())))
                }
            }
        };
    }

    module_for_unit!(kev, super::super::kev, "keV");
    module_for_unit!(percent, super::super::percent, "%");
}

/// Serde bridges for `Option<Vec<Quantity>>` fields with fixed unit labels.
pub mod opt_vec_quantity_serde {
    use luracs_numerics::Quantity;
    use serde::{Deserializer, Serializer};

    /// Serde bridge for an `Option<Vec<Quantity>>` measured in `cm`.
    pub mod cm {
        use super::*;

        /// Deserializes an optional sequence of `cm` [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::cm)
        }

        /// Serializes an optional sequence of `cm` [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }
    }

    /// Serde bridge for an `Option<Vec<Quantity>>` with dimensionless values.
    pub mod dimensionless {
        use super::*;

        /// Deserializes an optional sequence of dimensionless [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::dimensionless)
        }

        /// Serializes an optional sequence of dimensionless [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }
    }

    /// Shared unit-parameterized helpers used by the unit-specific vector bridges.
    pub mod inner {
        use luracs_numerics::Quantity;
        use luracs_numerics::Unit;
        use serde::{Deserialize, Deserializer, Serializer};

        /// Deserializes an optional sequence of [`Quantity`] values, tagging each element
        /// with the [`Unit`] produced by `unit_fn`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(
            d: D,
            unit_fn: fn() -> Unit,
        ) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let opt: Option<Vec<super::super::quantity_repr::Repr>> = Option::deserialize(d)?;
            Ok(opt.map(|v| {
                let u = unit_fn();
                v.into_iter().map(|r| r.into_quantity(u)).collect()
            }))
        }

        /// Serializes an optional sequence of [`Quantity`] values as `{ mean, std_dev }` entries.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            match v {
                Some(v) => {
                    let reprs: Vec<super::super::quantity_repr::Repr> = v
                        .iter()
                        .map(super::super::quantity_repr::Repr::from_quantity)
                        .collect();
                    serde::Serialize::serialize(&reprs, s)
                }
                None => s.serialize_none(),
            }
        }
    }
}

/// Wire representation used to serialize and deserialize [`luracs_numerics::Quantity`].
pub mod quantity_repr {
    use luracs_numerics::Quantity;
    use serde::{Deserialize, Serialize};

    /// Serializable `{ mean, std_dev }` pair representing an uncorrelated [`Quantity`].
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::{kev, quantity_repr::Repr};
    /// use luracs_numerics::Quantity;
    ///
    /// let q = Quantity::new(661.657, 0.003, kev());
    /// let repr = Repr::from_quantity(&q);
    /// assert!((repr.mean - 661.657).abs() < 1e-12);
    ///
    /// let restored = repr.into_quantity(kev());
    /// assert!((restored.value.std_dev() - 0.003).abs() < 1e-12);
    /// ```
    #[derive(Serialize, Deserialize)]
    pub struct Repr {
        /// Central value (mean) of the quantity.
        pub mean: f64,
        /// One-sigma standard uncertainty of the quantity.
        pub std_dev: f64,
    }

    impl Repr {
        /// Extracts the mean and standard deviation from `q`, dropping any correlation tracking.
        pub fn from_quantity(q: &Quantity) -> Self {
            Self {
                mean: q.value.mean(),
                std_dev: q.value.std_dev(),
            }
        }

        /// Reconstructs a [`Quantity`] with the supplied `unit` label.
        pub fn into_quantity(self, unit: luracs_numerics::Unit) -> Quantity {
            Quantity::new(self.mean, self.std_dev, unit)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_numerics::Quantity;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    struct DimlessOptVec {
        #[serde(with = "opt_vec_quantity_serde::dimensionless")]
        vals: Option<Vec<Quantity>>,
    }

    #[test]
    fn test_opt_vec_dimensionless_serde() {
        let some_vals = DimlessOptVec {
            vals: Some(vec![Quantity::new(1.5, 0.25, dimensionless())]),
        };
        let json = serde_json::to_string(&some_vals).unwrap();
        let decoded: DimlessOptVec = serde_json::from_str(&json).unwrap();
        let v = decoded.vals.expect("expected Some(vec![..])");
        assert_eq!(v.len(), 1);
        assert!((v[0].value.mean() - 1.5).abs() < 1e-12);
        assert!((v[0].value.std_dev() - 0.25).abs() < 1e-12);

        let none_vals = DimlessOptVec { vals: None };
        let json_none = serde_json::to_string(&none_vals).unwrap();
        let decoded_none: DimlessOptVec = serde_json::from_str(&json_none).unwrap();
        assert!(decoded_none.vals.is_none());
    }
}
