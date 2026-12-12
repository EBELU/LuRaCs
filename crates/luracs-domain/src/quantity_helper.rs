//! Helpers for working with [`luracs_numerics::Quantity`]: unit label constructors and
//! serde bridges (a `Quantity` is serialised as `{ "mean": …, "std_dev": … }`; correlations
//! are not persisted).

use luracs_numerics::Unit;

// ---------------------------------------------------------------------------
// Unit constructors
// ---------------------------------------------------------------------------

pub const fn dimensionless() -> Unit {
    Unit::ONE
}

pub const fn cm() -> Unit {
    Unit("cm")
}

pub const fn kev() -> Unit {
    Unit("keV")
}

pub const fn percent() -> Unit {
    Unit("%")
}

pub const fn seconds() -> Unit {
    Unit("s")
}

pub const fn bq_per_g() -> Unit {
    Unit("Bq.g^-1")
}

// ---------------------------------------------------------------------------
// Serde representation
// ---------------------------------------------------------------------------

pub mod quantity_repr {
    use luracs_numerics::Quantity;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    pub struct Repr {
        pub mean: f64,
        pub std_dev: f64,
    }

    impl Repr {
        pub fn from_quantity(q: &Quantity) -> Self {
            Self {
                mean: q.value.mean(),
                std_dev: q.value.std_dev(),
            }
        }

        pub fn into_quantity(self, unit: luracs_numerics::Unit) -> Quantity {
            Quantity::new(self.mean, self.std_dev, unit)
        }
    }
}

// ---------------------------------------------------------------------------
// Serde bridges: bare `Quantity` (non-optional field)
// ---------------------------------------------------------------------------

pub mod quantity_serde {
    macro_rules! module_for_unit {
        ($name:ident, $unit_fn:path) => {
            pub mod $name {
                use luracs_numerics::Quantity;
                use serde::{Deserialize, Deserializer, Serialize, Serializer};

                pub fn serialize<S>(v: &Quantity, s: S) -> Result<S::Ok, S::Error>
                where
                    S: Serializer,
                {
                    super::super::quantity_repr::Repr::from_quantity(v).serialize(s)
                }

                pub fn deserialize<'de, D>(d: D) -> Result<Quantity, D::Error>
                where
                    D: Deserializer<'de>,
                {
                    let r = super::super::quantity_repr::Repr::deserialize(d)?;
                    Ok(r.into_quantity($unit_fn()))
                }
            }
        };
    }

    module_for_unit!(seconds, super::super::seconds);
    module_for_unit!(bq_per_g, super::super::bq_per_g);
}

// ---------------------------------------------------------------------------
// Serde bridges: `Option<Quantity>` (single, optional)
// ---------------------------------------------------------------------------

pub mod opt_quantity_serde {
    macro_rules! module_for_unit {
        ($name:ident, $unit_fn:path) => {
            pub mod $name {
                use luracs_numerics::Quantity;
                use serde::{Deserialize, Deserializer, Serialize, Serializer};

                pub fn serialize<S>(v: &Option<Quantity>, s: S) -> Result<S::Ok, S::Error>
                where
                    S: Serializer,
                {
                    match v {
                        Some(q) => super::super::quantity_repr::Repr::from_quantity(q).serialize(s),
                        None => s.serialize_none(),
                    }
                }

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

    module_for_unit!(kev, super::super::kev);
    module_for_unit!(percent, super::super::percent);
}

// ---------------------------------------------------------------------------
// Serde bridges: `Option<Vec<Quantity>>`
// ---------------------------------------------------------------------------

pub mod opt_vec_quantity_serde {
    use luracs_numerics::Quantity;
    use serde::{Deserializer, Serializer};

    pub mod cm {
        use super::*;
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::cm)
        }
    }

    pub mod dimensionless {
        use super::*;
        pub fn serialize<S>(v: &Option<Vec<Quantity>>, s: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            super::inner::serialize(v, s)
        }
        pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<Quantity>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            super::inner::deserialize(d, super::super::dimensionless)
        }
    }

    pub mod inner {
        use luracs_numerics::Quantity;
        use luracs_numerics::Unit;
        use serde::{Deserialize, Deserializer, Serializer};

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
    fn test_bq_per_g_unit_and_opt_vec_dimensionless_serde() {
        assert_eq!(
            bq_per_g(),
            Unit("Bq.g^-1")
        );

        let some_vals = DimlessOptVec {
            vals: Some(vec![Quantity::new(
                1.5,
                0.25,
                dimensionless())]),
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
