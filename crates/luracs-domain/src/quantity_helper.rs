//! Helpers for working with [`luracs_numerics::Quantity`]: unit label constructors
//! and serde bridges.
//!
//! Each `Quantity` is serialized as `{ "mean": …, "std_dev": … }`; inter-variable
//! correlations are not persisted.

/// Serde bridges for `Option<Quantity>` fields with fixed unit labels.
pub mod opt_quantity_serde {
    /// Shared unit-parameterized helpers used by the unit-specific bridges.
    mod inner {
        use luracs_numerics::{Quantity, Unit};
        use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer};

        use super::super::quantity_repr::Repr;

        pub(super) fn deserialize<'de, D>(
            deserializer: D,
            unit_fn: fn() -> Unit,
        ) -> Result<Option<Quantity>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let opt = Option::<Repr>::deserialize(deserializer)?;
            let unit = unit_fn();
            Ok(opt.map(|repr| repr.into_quantity(unit)))
        }

        pub(super) fn serialize<S>(
            value: Option<&Quantity>,
            serializer: S,
        ) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            match value {
                Some(quantity) => Repr::from_quantity(quantity).serialize(serializer),
                None => serializer.serialize_none(),
            }
        }
    }

    /// Serde bridge for an `Option<Quantity>` measured in `keV`.
    pub mod kev {
        use luracs_numerics::Quantity;
        use serde::{Deserializer, Serializer};

        use super::inner;

        /// Deserializes an optional `keV` [`Quantity`] from `{ mean, std_dev }` or `null`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a valid
        /// [`Repr`](super::super::quantity_repr::Repr) mapping.
        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Quantity>, D::Error>
        where
            D: Deserializer<'de>,
        {
            inner::deserialize(deserializer, super::super::kev)
        }

        /// Serializes an optional `keV` [`Quantity`] as `{ mean, std_dev }` or `null`.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(value: &Option<Quantity>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            inner::serialize(value.as_ref(), serializer)
        }
    }

    /// Serde bridge for an `Option<Quantity>` measured in `%`.
    pub mod percent {
        use luracs_numerics::Quantity;
        use serde::{Deserializer, Serializer};

        use super::inner;

        /// Deserializes an optional `%` [`Quantity`] from `{ mean, std_dev }` or `null`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a valid
        /// [`Repr`](super::super::quantity_repr::Repr) mapping.
        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Quantity>, D::Error>
        where
            D: Deserializer<'de>,
        {
            inner::deserialize(deserializer, super::super::percent)
        }

        /// Serializes an optional `%` [`Quantity`] as `{ mean, std_dev }` or `null`.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(value: &Option<Quantity>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            inner::serialize(value.as_ref(), serializer)
        }
    }
}

/// Serde bridges for `Option<Vec<Quantity>>` fields with fixed unit labels.
pub mod opt_vec_quantity_serde {
    /// Serde bridge for an `Option<Vec<Quantity>>` measured in `cm`.
    pub mod cm {
        use luracs_numerics::Quantity;
        use serde::{Deserializer, Serializer};

        use super::inner;

        /// Deserializes an optional sequence of `cm` [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            inner::deserialize(deserializer, super::super::cm)
        }

        /// Serializes an optional sequence of `cm` [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(value: &Option<Vec<Quantity>>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            inner::serialize(value, serializer)
        }
    }

    /// Serde bridge for an `Option<Vec<Quantity>>` with dimensionless values.
    pub mod dimensionless {
        use luracs_numerics::Quantity;
        use serde::{Deserializer, Serializer};

        use super::inner;

        /// Deserializes an optional sequence of dimensionless [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            inner::deserialize(deserializer, super::super::dimensionless)
        }

        /// Serializes an optional sequence of dimensionless [`Quantity`] values.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(value: &Option<Vec<Quantity>>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            inner::serialize(value, serializer)
        }
    }

    /// Shared unit-parameterized helpers used by the unit-specific vector bridges.
    pub mod inner {
        use luracs_numerics::{Quantity, Unit};
        use serde::{Deserialize as _, Deserializer, Serializer};

        use super::super::quantity_repr::Repr;

        /// Deserializes an optional sequence of [`Quantity`] values, tagging each element
        /// with the [`Unit`] produced by `unit_fn`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a sequence
        /// of [`Repr`](super::super::quantity_repr::Repr) entries.
        pub fn deserialize<'de, D>(
            deserializer: D,
            unit_fn: fn() -> Unit,
        ) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let opt: Option<Vec<Repr>> = Option::deserialize(deserializer)?;
            Ok(opt.map(|entries| {
                let unit = unit_fn();
                entries
                    .into_iter()
                    .map(|repr| repr.into_quantity(unit))
                    .collect()
            }))
        }

        /// Serializes an optional sequence of [`Quantity`] values as `{ mean, std_dev }` entries.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S>(value: &Option<Vec<Quantity>>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            match value {
                Some(entries) => {
                    let reprs: Vec<Repr> = entries.iter().map(Repr::from_quantity).collect();
                    serde::Serialize::serialize(&reprs, serializer)
                }
                None => serializer.serialize_none(),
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
    #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
    pub struct Repr {
        /// Central value (mean) of the quantity.
        pub mean: f64,
        /// One-sigma standard uncertainty of the quantity.
        pub std_dev: f64,
    }

    impl Repr {
        /// Extracts the mean and standard deviation from `quantity`, dropping any correlation tracking.
        #[must_use]
        pub fn from_quantity(quantity: &Quantity) -> Self {
            Self {
                mean: quantity.value.mean(),
                std_dev: quantity.value.std_dev(),
            }
        }

        /// Reconstructs a [`Quantity`] with the supplied `unit` label.
        #[must_use]
        pub fn into_quantity(self, unit: luracs_numerics::Unit) -> Quantity {
            Quantity::new(self.mean, self.std_dev, unit)
        }
    }
}

use luracs_numerics::Unit;

/// Returns the centimeter (`"cm"`) unit label.
#[must_use]
pub const fn cm() -> Unit {
    Unit("cm")
}

/// Returns the dimensionless unit label ([`Unit::ONE`]).
#[must_use]
pub const fn dimensionless() -> Unit {
    Unit::ONE
}

/// Returns the kiloelectronvolt (`"keV"`) unit label.
#[must_use]
pub const fn kev() -> Unit {
    Unit("keV")
}

/// Returns the percent (`"%"`) unit label.
#[must_use]
pub const fn percent() -> Unit {
    Unit("%")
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
    fn opt_vec_dimensionless_serde() {
        let some_vals = DimlessOptVec {
            vals: Some(vec![Quantity::new(1.5_f64, 0.25_f64, dimensionless())]),
        };
        let json = serde_json::to_string(&some_vals).unwrap();
        let decoded: DimlessOptVec = serde_json::from_str(&json).unwrap();
        let values = decoded.vals.expect("expected Some(vec![..])");
        assert_eq!(values.len(), 1);
        let first = values.first().expect("expected one quantity");
        assert!((first.value.mean() - 1.5_f64).abs() < 1.0e-12_f64);
        assert!((first.value.std_dev() - 0.25_f64).abs() < 1.0e-12_f64);

        let none_vals = DimlessOptVec { vals: None };
        let json_none = serde_json::to_string(&none_vals).unwrap();
        let decoded_none: DimlessOptVec = serde_json::from_str(&json_none).unwrap();
        assert!(decoded_none.vals.is_none());
    }
}
