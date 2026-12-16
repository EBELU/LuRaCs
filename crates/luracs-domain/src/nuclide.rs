use iridium::{DataSource, Element, EmissionKind, NuclideId, NuclideRecordRef, Uncertain};
use luracs_numerics::Quantity;
use serde::{Deserialize, Serialize};

use super::quantity_helper::{kev, opt_quantity_serde, percent};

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

// ---------------------------------------------------------------------------
// EmissionSummary (lightweight Copy view across embedded & custom nuclides)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissionSummary {
    pub energy_kev: Uncertain<f64>,
    pub intensity_pct: Uncertain<f64>,
    pub kind: Option<EmissionKind>,
}

// ---------------------------------------------------------------------------
// NuclideView (zero-copy facade over iridium::NuclideRecordRef & CustomNuclide)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum NuclideView<'a> {
    Embedded(NuclideRecordRef<'a>),
    Custom(&'a CustomNuclide),
}

impl Emission {
    /// Equivalent to Python's `AnnihilationEmission`.
    pub fn annihilation() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: Some(Quantity::new(511.0, 1.0, kev())),
            intensity_percent: Some(Quantity::new(100.0, 1.0, percent())),
            r#type: Some(EmissionKind::Annihilation),
        }
    }

    /// Placeholder equivalent to Python's `EmptyEmission`.
    pub const fn empty() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: None,
            intensity_percent: None,
            r#type: None,
        }
    }

    /// True if this emission is a 511 keV annihilation line.
    pub fn is_annihilation(&self) -> bool {
        self.r#type == Some(EmissionKind::Annihilation)
    }

    /// True if this emission is a photon (`Gamma`, `XRay`, or `Annihilation`).
    pub fn is_photon(&self) -> bool {
        self.r#type.is_some_and(EmissionKind::is_photon)
    }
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

impl<'a> NuclideView<'a> {
    pub const fn as_embedded(&self) -> Option<NuclideRecordRef<'a>> {
        match self {
            Self::Embedded(rec) => Some(*rec),
            Self::Custom(_) => None,
        }
    }

    pub fn citation(&self) -> &'a str {
        match self {
            Self::Embedded(rec) => rec.citation(),
            Self::Custom(c) => &c.citation_ref,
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

    pub const fn element(&self) -> Element {
        match self {
            Self::Embedded(rec) => rec.id().element(),
            Self::Custom(c) => c.element,
        }
    }

    pub fn emission_count(&self) -> usize {
        match self {
            Self::Embedded(rec) => rec.emissions().len(),
            Self::Custom(c) => c.emissions.len(),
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

    pub const fn half_life_s(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.half_life_s(),
            Self::Custom(c) => c.half_life_s,
        }
    }

    pub fn has_emission_kind(&self, kind: EmissionKind) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_emission_kind(kind),
            Self::Custom(c) => c.emissions.iter().any(|e| e.r#type == Some(kind)),
        }
    }

    pub fn has_photons(&self) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_photons(),
            Self::Custom(c) => c.emissions.iter().any(Emission::is_photon),
        }
    }

    pub const fn id(&self) -> NuclideId {
        match self {
            Self::Embedded(rec) => rec.id(),
            Self::Custom(c) => c.nuclide,
        }
    }

    pub const fn source(&self) -> DataSource {
        match self {
            Self::Embedded(rec) => rec.source(),
            Self::Custom(_) => DataSource::Ensdf,
        }
    }

    pub const fn specific_activity_bq_per_g(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.specific_activity_bq_per_g(),
            Self::Custom(c) => c.specific_activity_bq_per_g,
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
        assert_eq!(view.element(), Element::Cs);
        assert_eq!(view.source(), DataSource::Ensdf);
        assert_eq!(view.citation(), "ENSDF");
        assert_eq!(view.half_life_s(), decoded.half_life_s);
        assert_eq!(
            view.specific_activity_bq_per_g(),
            decoded.specific_activity_bq_per_g
        );
        assert!(view.as_embedded().is_none());
        assert_eq!(view.emission_count(), 3);
        assert!(view.has_photons());
        assert!(view.has_emission_kind(EmissionKind::Gamma));
        assert!(!view.has_emission_kind(EmissionKind::Alpha));

        // Custom emissions() skips entries without energy_kev (empty) and keeps em + ann.
        let summaries = view.emissions();
        assert_eq!(summaries.len(), 2);
        assert!(summaries[0].is_photon());
        let converted = summaries[0].to_emission(cs137);
        assert_eq!(converted.parent_nuclide, Some(cs137));
        assert!(converted.is_photon());

        let daughters = view.daughters();
        assert_eq!(daughters, vec![(ba137m, "IT", 94.6)]);
    }

    #[test]
    fn test_embedded_nuclide_view_methods() {
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        let rec = iridium::DecayDb::all()
            .get(cs137)
            .expect("Cs-137 must exist in embedded DecayDb");
        let view = NuclideView::Embedded(rec);

        assert_eq!(view.id(), cs137);
        assert_eq!(view.element(), Element::Cs);
        let _ = view.source();
        let _ = view.citation();
        assert!(view.half_life_s().value > 0.0);
        assert!(view.specific_activity_bq_per_g().value > 0.0);
        assert!(view.as_embedded().is_some());
        assert_eq!(view.emission_count(), view.emissions().len());
        let _ = view.has_photons();
        let _ = view.has_emission_kind(EmissionKind::BetaMinus);
        assert!(!view.daughters().is_empty());

        // Also check an embedded nuclide with photon emissions (Ba-137m).
        let ba137m = NuclideId::from_name("Ba-137m").unwrap();
        let ba_view = NuclideView::Embedded(iridium::DecayDb::all().get(ba137m).unwrap());
        assert!(ba_view.has_photons());
        assert!(ba_view.has_emission_kind(EmissionKind::Gamma));
        assert!(ba_view.emissions().iter().any(|e| e.is_photon()));
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_emission_summary_to_emission_preserves_values(
                energy in 0.0_f64..10_000.0_f64,
                energy_unc in prop::option::of(0.0_f64..100.0_f64),
                intensity in 0.0_f64..100.0_f64,
                intensity_unc in prop::option::of(0.0_f64..10.0_f64),
                kind_idx in 0_usize..4_usize,
            ) {
                let kind = match kind_idx {
                    0 => Some(EmissionKind::Gamma),
                    1 => Some(EmissionKind::XRay),
                    2 => Some(EmissionKind::Alpha),
                    _ => None,
                };
                let summary = EmissionSummary {
                    energy_kev: Uncertain { value: energy, uncertainty: energy_unc },
                    intensity_pct: Uncertain { value: intensity, uncertainty: intensity_unc },
                    kind,
                };
                let parent = NuclideId::from_name("Co-60").unwrap();
                let em = summary.to_emission(parent);

                prop_assert_eq!(em.parent_nuclide, Some(parent));
                prop_assert_eq!(em.is_photon(), summary.is_photon());
                prop_assert_eq!(em.r#type, kind);
                let e_q = em.energy_kev.unwrap();
                prop_assert!((e_q.value.mean() - energy).abs() < 1e-12);
                prop_assert!((e_q.value.std_dev() - energy_unc.unwrap_or(0.0)).abs() < 1e-12);
                let i_q = em.intensity_percent.unwrap();
                prop_assert!((i_q.value.mean() - intensity).abs() < 1e-12);
                prop_assert!((i_q.value.std_dev() - intensity_unc.unwrap_or(0.0)).abs() < 1e-12);
            }
        }
    }
}
