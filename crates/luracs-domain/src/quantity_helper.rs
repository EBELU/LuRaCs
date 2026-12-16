//! Unit constructors and `serde` bridges for [`luracs_numerics::Quantity`].
//!
//! Each `Quantity` is serialized as `{ "mean": …, "std_dev": … }`; covariance
//! correlations between quantities are not persisted.

use luracs_numerics::Unit;

/// Returns the dimensionless unit (`Unit::ONE`).
pub const fn dimensionless() -> Unit {
    Unit::ONE
}

/// Returns the centimeter length unit (`"cm"`).
pub const fn cm() -> Unit {
    Unit("cm")
}

/// Returns the kiloelectronvolt energy unit (`"keV"`).
pub const fn kev() -> Unit {
    Unit("keV")
}

/// Returns the percentage unit (`"%"`).
pub const fn percent() -> Unit {
    Unit("%")
}

/// Wire representation used to serialize and deserialize [`luracs_numerics::Quantity`].
pub mod quantity_repr {
    use luracs_numerics::Quantity;
    use serde::{Deserialize, Serialize};

    /// Serializable `{ mean, std_dev }` representation of a [`Quantity`].
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::{kev, quantity_repr::Repr};
    /// use luracs_numerics::Quantity;
    ///
    /// let q = Quantity::new(661.657, 0.003, kev());
    /// let repr = Repr::from_quantity(&q);
    /// let restored = repr.into_quantity(kev());
    /// assert!((restored.value.mean() - 661.657).abs() < 1e-12);
    /// ```
    #[derive(Serialize, Deserialize)]
    pub struct Repr {
        /// Central value (mean) of the quantity.
        pub mean: f64,
        /// Standard deviation (1-sigma uncertainty) of the quantity.
        pub std_dev: f64,
    }

    impl Repr {
        /// Extracts the mean and standard deviation from `q`.
        pub fn from_quantity(q: &Quantity) -> Self {
            Self {
                mean: q.value.mean(),
                std_dev: q.value.std_dev(),
            }
        }

        /// Reconstructs a [`Quantity`] with the supplied `unit`.
        pub fn into_quantity(self, unit: luracs_numerics::Unit) -> Quantity {
            // NOTE: Persisted `{ mean, std_dev }` omits the unit and covariance links;
            // the field's serde adapter re-attaches its fixed physical unit on load.
            Quantity::new(self.mean, self.std_dev, unit)
        }
    }
}

/// `serde` adapters for `Option<Quantity>` fields with fixed physical units.
pub mod opt_quantity_serde {
    macro_rules! module_for_unit {
        ($name:ident, $unit_fn:path, $unit_label:literal) => {
            #[doc = concat!("`serde` adapter for `Option<Quantity>` with unit `", $unit_label, "`.")]
            pub mod $name {
                use luracs_numerics::Quantity;
                use serde::{Deserialize, Deserializer, Serialize, Serializer};

                /// Serializes an optional [`Quantity`] as `{ mean, std_dev }` or `null`.
                ///
                /// # Errors
                ///
                /// Returns an error if the underlying serializer fails.
                pub fn serialize<S>(v: &Option<Quantity>, s: S) -> Result<S::Ok, S::Error>
                where
                    S: Serializer,
                {
                    match v {
                        Some(q) => super::super::quantity_repr::Repr::from_quantity(q).serialize(s),
                        None => s.serialize_none(),
                    }
                }

                #[doc = concat!("Deserializes an optional [`Quantity`] and tags it with unit `", $unit_label, "`.")]
                ///
                /// # Errors
                ///
                /// Returns an error if the input is neither `null` nor a valid `{ mean, std_dev }` object.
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

/// `serde` adapters for `Option<Vec<Quantity>>` fields with fixed physical units.
pub mod opt_vec_quantity_serde {
    use luracs_numerics::Quantity;
    use serde::{Deserializer, Serializer};

    /// `serde` adapter for `Option<Vec<Quantity>>` values in centimeters (`cm`).
    pub mod cm {
        use super::*;

        /// Serializes an optional vector of centimeter quantities.
        ///
        /// # Errors
        ///
        /// Returns an error if the underlying serializer fails.
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }

        /// Deserializes an optional vector of quantities tagged with unit `cm`.
        ///
        /// # Errors
        ///
        /// Returns an error if the input is neither `null` nor a sequence of `{ mean, std_dev }` objects.
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::cm)
        }
    }

    /// `serde` adapter for dimensionless `Option<Vec<Quantity>>` values.
    pub mod dimensionless {
        use super::*;

        /// Serializes an optional vector of dimensionless quantities.
        ///
        /// # Errors
        ///
        /// Returns an error if the underlying serializer fails.
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }

        /// Deserializes an optional vector of dimensionless quantities.
        ///
        /// # Errors
        ///
        /// Returns an error if the input is neither `null` nor a sequence of `{ mean, std_dev }` objects.
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::dimensionless)
        }
    }

    /// Shared `Option<Vec<Quantity>>` serialization and deserialization helpers.
    pub mod inner {
        use luracs_numerics::Quantity;
        use luracs_numerics::Unit;
        use serde::{Deserialize, Deserializer, Serializer};

        /// Serializes an optional vector of [`Quantity`] values as a sequence of `{ mean, std_dev }` objects.
        ///
        /// # Errors
        ///
        /// Returns an error if the underlying serializer fails.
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

        /// Deserializes an optional vector of [`Quantity`] values, tagging each entry with `unit_fn()`.
        ///
        /// # Errors
        ///
        /// Returns an error if the input is neither `null` nor a sequence of `{ mean, std_dev }` objects.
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
