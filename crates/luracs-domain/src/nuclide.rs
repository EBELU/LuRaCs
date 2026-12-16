//! Nuclide decay records, discrete emission lines, and zero-copy database views.

use iridium::{DataSource, Element, EmissionKind, NuclideId, NuclideRecordRef, Uncertain};
use luracs_numerics::Quantity;
use serde::{Deserialize, Serialize};

use super::quantity_helper::{kev, opt_quantity_serde, percent};

/// Owned, serializable discrete radiation emission attached to a [`crate::Roi`] or [`CustomNuclide`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Emission {
    /// Parent nuclide identifier, or `None` for placeholder and 511 keV annihilation lines.
    pub parent_nuclide: Option<NuclideId>,

    /// Emission energy in `keV` with propagated uncertainty.
    #[serde(with = "opt_quantity_serde::kev")]
    pub energy_kev: Option<Quantity>,

    /// Emission intensity in percent (`%`) with propagated uncertainty.
    #[serde(with = "opt_quantity_serde::percent")]
    pub intensity_percent: Option<Quantity>,

    /// Radiation kind (e.g., gamma, X-ray, annihilation, alpha).
    pub r#type: Option<EmissionKind>,
}

impl Emission {
    /// Creates an empty placeholder emission with all fields set to `None`.
    pub const fn empty() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: None,
            intensity_percent: None,
            r#type: None,
        }
    }

    /// Creates a standard 511 keV positron-annihilation photon emission (`100 ± 1 %`).
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::Emission;
    ///
    /// let ann = Emission::annihilation();
    /// assert!(ann.is_annihilation());
    /// assert!(ann.is_photon());
    /// ```
    pub fn annihilation() -> Self {
        Self {
            parent_nuclide: None,
            energy_kev: Some(Quantity::new(511.0, 1.0, kev())),
            intensity_percent: Some(Quantity::new(100.0, 1.0, percent())),
            r#type: Some(EmissionKind::Annihilation),
        }
    }

    /// Returns `true` if this emission is a photon (`Gamma`, `XRay`, or `Annihilation`).
    pub fn is_photon(&self) -> bool {
        self.r#type.is_some_and(EmissionKind::is_photon)
    }

    /// Returns `true` if this emission is a 511 keV annihilation line.
    pub fn is_annihilation(&self) -> bool {
        self.r#type == Some(EmissionKind::Annihilation)
    }
}

/// Lightweight [`Copy`] summary of a single emission line shared by embedded and custom nuclides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissionSummary {
    /// Emission energy in `keV` with optional 1-sigma uncertainty.
    pub energy_kev: Uncertain<f64>,
    /// Emission intensity in percent (`%`) with optional 1-sigma uncertainty.
    pub intensity_pct: Uncertain<f64>,
    /// Radiation kind, if known.
    pub kind: Option<EmissionKind>,
}

impl EmissionSummary {
    /// Returns `true` if this emission is a photon (`Gamma`, `XRay`, or `Annihilation`).
    pub fn is_photon(self) -> bool {
        self.kind.is_some_and(EmissionKind::is_photon)
    }

    /// Converts this summary into an owned [`Emission`] attributed to `parent`.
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

/// User-defined or runtime-loaded nuclide record overriding the embedded `iridium::DecayDb`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomNuclide {
    /// Canonical nuclide identifier from `iridium`.
    pub nuclide: NuclideId,

    /// Chemical element of this nuclide.
    pub element: Element,

    /// Decay daughters as `(daughter_id, decay_mode, branching_pct)` tuples.
    pub daughters: Vec<(NuclideId, String, f64)>,

    /// Half-life in seconds (`s`) with optional uncertainty.
    pub half_life_s: Uncertain<f64>,

    /// Specific activity in becquerels per gram (`Bq/g`) with optional uncertainty.
    pub specific_activity_bq_per_g: Uncertain<f64>,

    /// Literature or database citation string (e.g., `"ENSDF"`).
    pub citation_ref: String,

    /// Discrete radiation emission lines for this nuclide.
    #[serde(default)]
    pub emissions: Vec<Emission>,
}

/// Zero-copy facade unifying embedded `iridium::NuclideRecordRef` entries and [`CustomNuclide`] overrides.
#[derive(Debug, Clone, Copy)]
pub enum NuclideView<'a> {
    /// Record borrowed from the embedded `iridium` decay database.
    Embedded(NuclideRecordRef<'a>),
    /// Record borrowed from a runtime [`CustomNuclide`] override.
    Custom(&'a CustomNuclide),
}

impl<'a> NuclideView<'a> {
    /// Returns the canonical nuclide identifier.
    pub const fn id(&self) -> NuclideId {
        match self {
            Self::Embedded(rec) => rec.id(),
            Self::Custom(c) => c.nuclide,
        }
    }

    /// Returns the chemical element of the nuclide.
    pub const fn element(&self) -> Element {
        match self {
            Self::Embedded(rec) => rec.id().element(),
            Self::Custom(c) => c.element,
        }
    }

    /// Returns the nuclear data source (`DataSource::Ensdf` for custom overrides).
    pub const fn source(&self) -> DataSource {
        match self {
            Self::Embedded(rec) => rec.source(),
            Self::Custom(_) => DataSource::Ensdf,
        }
    }

    /// Returns the citation reference string for this record.
    pub fn citation(&self) -> &'a str {
        match self {
            Self::Embedded(rec) => rec.citation(),
            Self::Custom(c) => &c.citation_ref,
        }
    }

    /// Returns the half-life in seconds (`s`) with optional uncertainty.
    pub const fn half_life_s(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.half_life_s(),
            Self::Custom(c) => c.half_life_s,
        }
    }

    /// Returns the specific activity in `Bq/g` with optional uncertainty.
    pub const fn specific_activity_bq_per_g(&self) -> Uncertain<f64> {
        match self {
            Self::Embedded(rec) => rec.specific_activity_bq_per_g(),
            Self::Custom(c) => c.specific_activity_bq_per_g,
        }
    }

    /// Returns the underlying embedded record if this view is [`Self::Embedded`].
    pub const fn as_embedded(&self) -> Option<NuclideRecordRef<'a>> {
        match self {
            Self::Embedded(rec) => Some(*rec),
            Self::Custom(_) => None,
        }
    }

    /// Returns the total number of stored emission entries.
    pub fn emission_count(&self) -> usize {
        match self {
            Self::Embedded(rec) => rec.emissions().len(),
            Self::Custom(c) => c.emissions.len(),
        }
    }

    /// Returns `true` if the nuclide has at least one photon emission line.
    pub fn has_photons(&self) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_photons(),
            Self::Custom(c) => c.emissions.iter().any(Emission::is_photon),
        }
    }

    /// Returns `true` if the nuclide has at least one emission of the given `kind`.
    pub fn has_emission_kind(&self, kind: EmissionKind) -> bool {
        match self {
            Self::Embedded(rec) => rec.has_emission_kind(kind),
            Self::Custom(c) => c.emissions.iter().any(|e| e.r#type == Some(kind)),
        }
    }

    /// Returns all discrete emission lines as lightweight [`EmissionSummary`] values.
    ///
    /// For [`Self::Custom`] records, placeholder entries without an energy are omitted.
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
                    // NOTE: Skip placeholder entries lacking an energy; missing intensity
                    // defaults to exact `0.0 %`.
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

    /// Returns decay daughters as `(daughter_id, mode_str, branching_pct)` tuples.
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
