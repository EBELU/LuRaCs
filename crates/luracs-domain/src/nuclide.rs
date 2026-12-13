use iridium::{DataSource, Element, EmissionKind, EmissionRef, NuclideId, NuclideRecordRef, Uncertain};
use luracs_numerics::Quantity;
use serde::{Deserialize, Serialize};

use super::quantity_helper::{kev, opt_quantity_serde, percent};

// ---------------------------------------------------------------------------
// Emission (owned, deserializable ROI attachment)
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

    pub r#type: Option<EmissionKind>,
}

impl Emission {
    /// Placeholder equivalent to Python's `EmptyEmission`.
    pub const fn empty() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: None,
            intensity_percent: None,
            r#type: None,
        }
    }

    /// Equivalent to Python's `AnnihilationEmission`.
    pub fn annihilation() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: Some(Quantity::new(511.0, 1.0, kev())),
            intensity_percent: Some(Quantity::new(100.0, 1.0, percent())),
            r#type: Some(EmissionKind::Annihilation),
        }
    }

    /// Construct an owned ROI [`Emission`] from an `iridium` database [`EmissionRef`].
    pub fn from_ref(parent: NuclideId, em: EmissionRef<'_>) -> Self {
        Self {
            parent_nuclide: Some(parent),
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
            r#type: Some(em.kind),
        }
    }

    /// True if this emission is a photon (`Gamma`, `XRay`, or `Annihilation`).
    pub fn is_photon(&self) -> bool {
        self.r#type.is_some_and(EmissionKind::is_photon)
    }

    /// True if this emission is a 511 keV annihilation line.
    pub fn is_annihilation(&self) -> bool {
        self.r#type == Some(EmissionKind::Annihilation)
    }
}

// ---------------------------------------------------------------------------
// EmissionSummary (lightweight Copy view across embedded & custom nuclides)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissionSummary {
    pub energy_kev: Uncertain<f64>,
    pub intensity_pct: Uncertain<f64>,
    pub kind: Option<EmissionKind>,
}

impl EmissionSummary {
    pub fn is_photon(self) -> bool {
        self.kind.is_some_and(EmissionKind::is_photon)
    }

    pub fn to_emission(self, parent: NuclideId) -> Emission {
        Emission {
            parent_nuclide: Some(parent),
            energy_kev: Some(Quantity::new(
                self.energy_kev.value,
                self.energy_kev.uncertainty.unwrap_or(0.0),
                kev(),
            )),
            intensity_percent: Some(Quantity::new(
                self.intensity_pct.value,
                self.intensity_pct.uncertainty.unwrap_or(0.0),
                percent(),
            )),
            r#type: self.kind,
        }
    }
}

// ---------------------------------------------------------------------------
// CustomNuclide (optional runtime JSON override on top of iridium::DecayDb)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomNuclide {
    /// Canonical nuclide identifier from `iridium`.
    pub nuclide: NuclideId,

    /// Chemical element from `iridium::Element`.
    pub element: Element,

    pub daughters: Vec<(NuclideId, String, f64)>,

    /// Half-life with optional uncertainty (seconds).
    pub half_life_s: Uncertain<f64>,

    /// Specific activity with optional uncertainty (Bq/g).
    pub specific_activity_bq_per_g: Uncertain<f64>,

    pub citation_ref: String,

    #[serde(default)]
    pub emissions: Vec<Emission>,
}

// ---------------------------------------------------------------------------
// NuclideView (zero-copy facade over iridium::NuclideRecordRef & CustomNuclide)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum NuclideView<'a> {
    Embedded(NuclideRecordRef<'a>),
    Custom(&'a CustomNuclide),
}

impl<'a> NuclideView<'a> {
    pub const fn id(&self) -> NuclideId {
        match self {
            Self::Embedded(rec) => rec.id(),
            Self::Custom(c) => c.nuclide,
        }
    }

    pub const fn element(&self) -> Element {
        match self {
            Self::Embedded(rec) => rec.id().element(),
            Self::Custom(c) => c.element,
        }
    }

    pub const fn source(&self) -> DataSource {
        match self {
            Self::Embedded(rec) => rec.source(),
            Self::Custom(_) => DataSource::Ensdf,
        }
    }

    pub fn citation(&self) -> &'a str {
        match self {
            Self::Embedded(rec) => rec.citation(),
            Self::Custom(c) => &c.citation_ref,
        }
    }

    pub const fn half_life_s(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.half_life_s(),
            Self::Custom(c) => c.half_life_s,
        }
    }

    pub const fn specific_activity_bq_per_g(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.specific_activity_bq_per_g(),
            Self::Custom(c) => c.specific_activity_bq_per_g,
        }
    }

    pub const fn as_embedded(&self) -> Option<NuclideRecordRef<'a>> {
        match self {
            Self::Embedded(rec) => Some(*rec),
            Self::Custom(_) => None,
        }
    }

    pub fn emission_count(&self) -> usize {
        match self {
            Self::Embedded(rec) => rec.emissions().len(),
            Self::Custom(c) => c.emissions.len(),
        }
    }

    pub fn has_photons(&self) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_photons(),
            Self::Custom(c) => c.emissions.iter().any(Emission::is_photon),
        }
    }

    pub fn has_emission_kind(&self, kind: EmissionKind) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_emission_kind(kind),
            Self::Custom(c) => c.emissions.iter().any(|e| e.r#type == Some(kind)),
        }
    }

    /// Return all discrete emission lines as lightweight [`EmissionSummary`] values.
    pub fn emissions(&self) -> Vec<EmissionSummary> {
        match self {
            Self::Embedded(rec) => rec
                .emissions()
                .map(|em| EmissionSummary {
                    energy_kev: em.energy_kev,
                    intensity_pct: em.intensity_pct,
                    kind: Some(em.kind),
                })
                .collect(),
            Self::Custom(c) => c
                .emissions
                .iter()
                .filter_map(|em| {
                    let e = em.energy_kev.as_ref()?;
                    let i = em.intensity_percent.as_ref();
                    Some(EmissionSummary {
                        energy_kev: Uncertain::new(e.value.mean(), e.value.std_dev()),
                        intensity_pct: i.map_or(Uncertain::exact(0.0), |q| {
                            Uncertain::new(q.value.mean(), q.value.std_dev())
                        }),
                        kind: em.r#type,
                    })
                })
                .collect(),
        }
    }

    /// Return decay daughters as `(daughter_id, mode_str, branching_pct)`.
    pub fn daughters(&self) -> Vec<(NuclideId, &'a str, f64)> {
        match self {
            Self::Embedded(rec) => rec
                .daughters()
                .filter_map(|b| Some((b.daughter?, b.mode, b.branching_pct)))
                .collect(),
            Self::Custom(c) => c
                .daughters
                .iter()
                .map(|(id, mode, br)| (*id, mode.as_str(), *br))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_emission_and_custom_nuclide_serde_roundtrip() {
        let empty = Emission::empty();
        assert!(empty.parent_nuclide.is_none());
        assert!(empty.energy_kev.is_none());
        assert!(!empty.is_photon());

        let ann = Emission::annihilation();
        assert_eq!(ann.r#type, Some(EmissionKind::Annihilation));
        assert!(ann.is_annihilation());
        assert!(ann.is_photon());

        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        let ba137m = NuclideId::from_name("Ba-137m").unwrap();
        let em = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(Quantity::new(661.657, 0.003, kev())),
            intensity_percent: Some(Quantity::new(85.1, 0.2, percent())),
            r#type: Some(EmissionKind::Gamma),
        };

        let nuclide = CustomNuclide {
            nuclide: cs137,
            element: Element::Cs,
            daughters: vec![(ba137m, "IT".to_string(), 94.6)],
            half_life_s: Uncertain::new(9.49e8, 1e6),
            specific_activity_bq_per_g: Uncertain::new(3.21e12, 1e10),
            citation_ref: "ENSDF".to_string(),
            emissions: vec![em, empty, ann],
        };

        let json = serde_json::to_string(&nuclide).unwrap();
        let decoded: CustomNuclide = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.nuclide, cs137);
        assert_eq!(decoded.element, Element::Cs);
        assert_eq!(decoded.daughters.len(), 1);
        assert_eq!(decoded.emissions.len(), 3);

        let view = NuclideView::Custom(&decoded);
        assert_eq!(view.id(), cs137);
        assert!(view.has_photons());
        assert!(view.has_emission_kind(EmissionKind::Gamma));
    }
}
