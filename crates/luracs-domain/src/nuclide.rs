use iridium::{Element, EmissionKind, NuclideId, NuclideRecordRef};
use luracs_numerics::Quantity;
use serde::{Deserialize, Serialize};

use super::quantity_helper::{bq_per_g, kev, opt_quantity_serde, percent, quantity_serde, seconds};

// ---------------------------------------------------------------------------
// Controlled vocabularies
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EmissionType {
    Gamma,
    Annihilation,
    BetaMinus,
    BetaPlus,
    Alpha,
    XRay,
    ConversionElectron,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EmissionOrigin {
    Annihilation,
    NuclearDecay,
}

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Emission {
    /// `None` for placeholder / annihilation emissions, where there is no
    /// single parent nuclide.
    pub parent_nuclide: Option<NuclideId>,

    /// Energy in keV, with uncertainty folded in.
    #[serde(with = "opt_quantity_serde::kev")]
    pub energy_kev: Option<Quantity>,

    /// Intensity as percent, with uncertainty folded in.
    #[serde(with = "opt_quantity_serde::percent")]
    pub intensity_percent: Option<Quantity>,

    pub r#type: Option<EmissionType>,
    pub origin: Option<EmissionOrigin>,
}

impl Emission {
    /// Placeholder equivalent to Python's `EmptyEmission`.
    pub const fn empty() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: None,
            intensity_percent: None,
            r#type: None,
            origin: None,
        }
    }

    /// Equivalent to Python's `AnnihilationEmission`.
    pub fn annihilation() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: Some(Quantity::new(511.0, 1.0, kev())),
            intensity_percent: Some(Quantity::new(100.0, 1.0, percent())),
            r#type: Some(EmissionType::Annihilation),
            origin: Some(EmissionOrigin::Annihilation),
        }
    }
}

// ---------------------------------------------------------------------------
// Nuclide
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Nuclide {
    /// Canonical nuclide identifier from `iridium`.
    pub nuclide: NuclideId,

    /// Chemical element from `iridium::Element`.
    pub element: Element,

    pub daughters: Vec<(NuclideId, String, f64)>,

    /// Half-life with uncertainty (seconds).
    #[serde(with = "quantity_serde::seconds")]
    pub half_life_s: Quantity,

    /// Specific activity with uncertainty (Bq/g).
    #[serde(with = "quantity_serde::bq_per_g")]
    pub specific_activity_bq_per_g: Quantity,

    pub citation_ref: String,

    #[serde(default)]
    pub emissions: Vec<Emission>,
}

impl Nuclide {
    /// Convert an evaluated [`NuclideRecordRef`] from `iridium::DecayDb` into a domain [`Nuclide`].
    pub fn from_decay_record(rec: NuclideRecordRef<'_>) -> Self {
        let id = rec.id();
        let hl = rec.half_life_s();
        let hl_val = if hl.value.is_finite() { hl.value } else { 0.0 };
        let hl_err = hl.uncertainty.unwrap_or(0.0);

        let sa = rec.specific_activity_bq_per_g();
        let sa_val = if sa.value.is_finite() { sa.value } else { 0.0 };
        let sa_err = sa.uncertainty.unwrap_or(0.0);

        let daughters = rec
            .daughters()
            .filter_map(|b| {
                let d_id = b.daughter?;
                Some((d_id, b.mode.to_owned(), b.branching_pct))
            })
            .collect();

        let emissions = rec
            .emissions()
            .map(|em| {
                let (kind, origin) = match em.kind {
                    EmissionKind::Gamma => (
                        Some(EmissionType::Gamma),
                        Some(EmissionOrigin::NuclearDecay),
                    ),
                    EmissionKind::XRay => {
                        (Some(EmissionType::XRay), Some(EmissionOrigin::NuclearDecay))
                    }
                    EmissionKind::Alpha => (
                        Some(EmissionType::Alpha),
                        Some(EmissionOrigin::NuclearDecay),
                    ),
                    EmissionKind::BetaMinus => (
                        Some(EmissionType::BetaMinus),
                        Some(EmissionOrigin::NuclearDecay),
                    ),
                    EmissionKind::BetaPlus => (
                        Some(EmissionType::BetaPlus),
                        Some(EmissionOrigin::NuclearDecay),
                    ),
                    EmissionKind::Annihilation => (
                        Some(EmissionType::Annihilation),
                        Some(EmissionOrigin::Annihilation),
                    ),
                    EmissionKind::ConversionElectron | EmissionKind::Auger => (
                        Some(EmissionType::ConversionElectron),
                        Some(EmissionOrigin::NuclearDecay),
                    ),
                    _ => (None, Some(EmissionOrigin::NuclearDecay)),
                };
                Emission {
                    parent_nuclide: Some(id),
                    energy_kev: Some(Quantity::new(
                        em.energy_kev.value,
                        em.energy_kev.uncertainty.unwrap_or(0.0),
                        kev(),
                    )),
                    intensity_percent: Some(Quantity::new(
                        em.intensity_pct.value,
                        em.intensity_pct.uncertainty.unwrap_or(0.0),
                        percent(),
                    )),
                    r#type: kind,
                    origin,
                }
            })
            .collect();

        Self {
            nuclide: id,
            element: id.element(),
            daughters,
            half_life_s: Quantity::new(hl_val, hl_err, seconds()),
            specific_activity_bq_per_g: Quantity::new(sa_val, sa_err, bq_per_g()),
            citation_ref: rec.citation().to_owned(),
            emissions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_emission_and_nuclide_serde_roundtrip() {
        let empty = Emission::empty();
        assert!(empty.parent_nuclide.is_none());
        assert!(empty.energy_kev.is_none());

        let ann = Emission::annihilation();
        assert_eq!(ann.r#type, Some(EmissionType::Annihilation));
        assert_eq!(ann.origin, Some(EmissionOrigin::Annihilation));

        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        let ba137m = NuclideId::from_name("Ba-137m").unwrap();
        let em = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(Quantity::new(661.657, 0.003, kev())),
            intensity_percent: Some(Quantity::new(85.1, 0.2, percent())),
            r#type: Some(EmissionType::Gamma),
            origin: Some(EmissionOrigin::NuclearDecay),
        };

        let nuclide = Nuclide {
            nuclide: cs137,
            element: Element::Cs,
            daughters: vec![(ba137m, "IT".to_string(), 0.946)],
            half_life_s: Quantity::new(9.49e8, 1e6, seconds()),
            specific_activity_bq_per_g: Quantity::new(3.21e12, 1e10, bq_per_g()),
            citation_ref: "ENSDF".to_string(),
            emissions: vec![em, empty, ann],
        };

        let json = serde_json::to_string(&nuclide).unwrap();
        let decoded: Nuclide = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.nuclide, cs137);
        assert_eq!(decoded.element, Element::Cs);
        assert_eq!(decoded.daughters.len(), 1);
        assert_eq!(decoded.emissions.len(), 3);
    }
}
