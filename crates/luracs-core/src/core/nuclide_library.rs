//! Nuclide database wrapper with energy matching, decay-chain lookup, and runtime JSON overrides.
//!
//! [`NuclideLibrary`] lazily queries the embedded [`iridium::DecayDb::all`] dataset
//! while allowing optional custom JSON overrides to shadow embedded records by [`NuclideId`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use iridium::{DataSource, DecayDb, EmissionFilter, EmissionKind, NuclideId, Uncertain};
use luracs_domain::{Color, CustomNuclide, Emission, EmissionSummary, NuclideView, Roi};
use luracs_io::{NuclideLoadError, load_nuclide_data};
use thiserror::Error;

/// Errors returned when loading or inserting custom nuclide records.
#[derive(Debug, Error)]
pub enum NuclideLibraryError {
    /// Failed to load or parse custom JSON nuclide files from disk.
    #[error("failed to load nuclide data: {0}")]
    Load(#[from] NuclideLoadError),

    /// A custom override for this nuclide identifier is already registered.
    #[error("nuclide {0:?} is already present in the library")]
    DuplicateNuclide(String),

    /// Nuclide name could not be parsed into a valid [`NuclideId`].
    #[error("invalid nuclide name {0:?}")]
    InvalidNuclideName(String),
}

/// Convenience result alias for nuclide library operations.
pub type Result<T> = std::result::Result<T, NuclideLibraryError>;

/// Events emitted by [`NuclideLibrary`] when the visible nuclide selection changes.
#[derive(Debug, Clone)]
pub enum NuclideLibraryEvent {
    /// Emitted by [`NuclideLibrary::track_selected_nuclide`] when a nuclide is shown or hidden.
    ViewCheckChanged {
        /// Identifier of the toggled nuclide.
        nuclide: NuclideId,
        /// `true` if the nuclide's emission lines should be displayed.
        show: bool,
        /// Requested display color forwarded to plot overlays.
        color: Color,
    },
}

/// Parameters controlling energy-to-nuclide emission matching in [`NuclideLibrary::match_energy_with`].
#[derive(Debug, Clone, Copy)]
pub struct MatchOptions {
    /// When `true` and [`NuclideLibrary::selected`] is non-empty, restrict matching to selected nuclides.
    pub match_only_shown: bool,
    /// Half-width of the energy search window in `keV` (must be positive).
    pub window: f64,
    /// Weight candidate score by branching intensity so stronger lines win close tie-breaks.
    pub weight_by_intensity: bool,
    /// Minimum emission intensity threshold in percent (defaults to `-inf`, keeping all lines).
    pub filter_by_intensity_percent: f64,
    /// When `true`, restrict matching to photon emissions (`Gamma`, `XRay`, `Annihilation`) and untyped test lines.
    pub photons_only: bool,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            match_only_shown: true,
            window: 50.0,
            weight_by_intensity: true,
            filter_by_intensity_percent: f64::NEG_INFINITY,
            photons_only: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Decay chains
// ---------------------------------------------------------------------------

/// Named decay series `(display_label, root_nuclide_name)`.
///
/// Members are resolved dynamically from `iridium::DecayDb::all().decay_chain_with_isomers(...)`
/// so intermediate metastable isomers (such as `Pa-234m` in the U-238 series) are included.
const DECAY_CHAINS: &[(&str, &str)] = &[
    ("Th-232 -- Chain", "Th-232"),
    ("U-235 -- Chain", "U-235"),
    ("Np-237 -- Chain", "Np-237"),
    ("U-238 -- Chain", "U-238"),
];

/// Lazily backed nuclide catalog supporting energy matching, decay chains, and custom JSON overrides.
pub struct NuclideLibrary {
    /// Optional embedded `iridium::DecayDb` queried lazily (zero-copy).
    db: Option<&'static DecayDb>,
    /// Optional runtime JSON overrides / custom nuclides taking precedence over `db`.
    overrides: HashMap<NuclideId, CustomNuclide>,
    selected: HashSet<NuclideId>,
    events: VecDeque<NuclideLibraryEvent>,
}

impl Default for NuclideLibrary {
    fn default() -> Self {
        Self::from_embedded_all()
    }
}

impl NuclideLibrary {
    /// Creates a library lazily backed by the embedded [`iridium::DecayDb::all`] dataset.
    pub fn from_embedded_all() -> Self {
        Self {
            db: Some(DecayDb::all()),
            overrides: HashMap::new(),
            selected: HashSet::new(),
            events: VecDeque::new(),
        }
    }

    /// Creates a library backed by [`iridium::DecayDb::all`] overlaid with any `*.json` overrides in `nuclide_data_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::Load`] if any JSON file in `nuclide_data_dir` cannot be read or parsed.
    pub fn from_embedded_with_dir(nuclide_data_dir: &Path) -> Result<Self> {
        let mut lib = Self::from_embedded_all();
        if nuclide_data_dir.is_dir() {
            let pattern = nuclide_data_dir.join("*.json");
            let pattern = pattern.to_string_lossy().to_string();
            for n in load_nuclide_data(&pattern)? {
                lib.overrides.insert(n.nuclide, n);
            }
        }
        Ok(lib)
    }

    /// Loads only `*.json` nuclide overrides from `nuclide_data_dir` without attaching the embedded database.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::Load`] if reading/parsing fails, or
    /// [`NuclideLibraryError::DuplicateNuclide`] if two files define the same [`NuclideId`].
    pub fn load_from_dir(nuclide_data_dir: &Path) -> Result<Self> {
        let pattern = nuclide_data_dir.join("*.json");
        let pattern = pattern.to_string_lossy().to_string();
        let nuclides = load_nuclide_data(&pattern)?;

        let mut lib = Self::empty();
        for n in nuclides {
            lib.insert_internal(n)?;
        }
        tracing::info!(
            dir = %nuclide_data_dir.display(),
            count = lib.overrides.len(),
            "Loaded custom nuclide library"
        );
        Ok(lib)
    }

    /// Creates an empty library with neither the embedded database nor custom overrides.
    pub fn empty() -> Self {
        Self {
            db: None,
            overrides: HashMap::new(),
            selected: HashSet::new(),
            events: VecDeque::new(),
        }
    }

    /// Inserts a custom nuclide override into the library.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::DuplicateNuclide`] if `nuclide.nuclide` is already present in the override table.
    pub fn add_nuclide(&mut self, nuclide: CustomNuclide) -> Result<()> {
        self.insert_internal(nuclide)
    }

    /// Looks up a nuclide by canonical [`NuclideId`], preferring any runtime override over the embedded DB.
    pub fn get_nuclide(&self, id: NuclideId) -> Option<NuclideView<'_>> {
        if let Some(custom) = self.overrides.get(&id) {
            return Some(NuclideView::Custom(custom));
        }
        self.db.and_then(|db| db.get(id)).map(NuclideView::Embedded)
    }

    /// Looks up a nuclide by any accepted name spelling (for example `"U-238"`, `"U238"`, or `"Am242m"`).
    pub fn get_nuclide_by_name(&self, name: &str) -> Option<NuclideView<'_>> {
        let id = NuclideId::from_name(name).ok()?;
        self.get_nuclide(id)
    }

    /// Returns all known nuclide IDs sorted by mass number, optionally restricted to photon emitters.
    pub fn sorted_nuclide_ids(&self, require_photon_emissions: bool) -> Vec<NuclideId> {
        let capacity = self.db.map_or(0, DecayDb::len) + self.overrides.len();
        let mut ids = Vec::with_capacity(capacity);

        if let Some(db) = self.db {
            for rec in db.iter() {
                let id = rec.id();
                if self.overrides.contains_key(&id) {
                    continue;
                }
                if !require_photon_emissions || rec.has_photons() {
                    ids.push(id);
                }
            }
        }
        for (&id, custom) in &self.overrides {
            if !require_photon_emissions || custom.emissions.iter().any(Emission::is_photon) {
                ids.push(id);
            }
        }

        ids.sort_by_key(|id| id.a());
        ids
    }

    /// Returns canonical display names (for example `"U-238"`, `"Tc-99m"`) sorted by mass number.
    pub fn sorted_nuclide_names(&self, require_photon_emissions: bool) -> Vec<String> {
        self.sorted_nuclide_ids(require_photon_emissions)
            .into_iter()
            .map(NuclideId::to_name)
            .collect()
    }

    /// Returns the set of nuclide IDs currently selected for plot emission-line overlay.
    pub const fn selected(&self) -> &HashSet<NuclideId> {
        &self.selected
    }

    /// Returns the static table of named decay series `(display_label, root_nuclide_name)`.
    pub const fn decay_chains(&self) -> &'static [(&'static str, &'static str)] {
        DECAY_CHAINS
    }

    /// Walks the decay chain (including metastable isomers) starting from `parent` via [`iridium::DecayDb::all`].
    pub fn decay_chain_ids_for(&self, parent: NuclideId) -> Vec<NuclideId> {
        DecayDb::all().decay_chain_with_isomers(parent, 0.01)
    }

    /// Resolves a named decay series from [`Self::decay_chains`] into its member [`NuclideId`] list.
    pub fn decay_chain_ids(&self, chain_name: &str) -> Option<Vec<NuclideId>> {
        let (_, root_name) = DECAY_CHAINS.iter().find(|(n, _)| *n == chain_name)?;
        let root = NuclideId::from_name(root_name).ok()?;
        Some(self.decay_chain_ids_for(root))
    }

    /// Queries all discrete emissions within `center_kev ± half_width_kev` (`keV`), merging overrides over the embedded DB.
    pub fn emissions_in_window(
        &self,
        center_kev: f64,
        half_width_kev: f64,
        min_intensity_pct: Option<f64>,
        photons_only: bool,
    ) -> Vec<(NuclideId, DataSource, EmissionSummary)> {
        let hw = half_width_kev.abs();
        let mut out = Vec::new();
        if let Some(db) = self.db {
            let filter = EmissionFilter {
                min_intensity_pct,
                kinds: photons_only.then_some(EmissionKind::PHOTONS),
            };
            for hit in db.emissions_in_window(center_kev, hw, filter) {
                if self.overrides.contains_key(&hit.nuclide) {
                    continue;
                }
                out.push((
                    hit.nuclide,
                    hit.source,
                    EmissionSummary {
                        energy_kev: hit.emission.energy_kev,
                        intensity_pct: hit.emission.intensity_pct,
                        kind: Some(hit.emission.kind),
                    },
                ));
            }
        }
        for (&id, custom) in &self.overrides {
            for em in custom_emission_summaries(custom) {
                if !em.energy_kev.value.is_finite() || (em.energy_kev.value - center_kev).abs() > hw
                {
                    continue;
                }
                if photons_only && !em.is_photon() {
                    continue;
                }
                if let Some(min_i) = min_intensity_pct
                    && em.intensity_pct.value < min_i
                {
                    continue;
                }
                out.push((id, DataSource::Ensdf, em));
            }
        }
        out
    }

    /// Returns the best matching emission for `energy` (`keV`) using default [`MatchOptions`].
    ///
    /// Matches within relative tolerance of `511 keV` are normalized to [`Emission::annihilation`].
    pub fn match_energy_to_nuclide(&self, energy: f64) -> Option<Emission> {
        self.match_energy_with(energy, MatchOptions::default())
    }

    /// Returns the best matching emission for `energy` (`keV`) under explicit [`MatchOptions`].
    pub fn match_energy_with(&self, energy: f64, opts: MatchOptions) -> Option<Emission> {
        let mut best: Option<(f64, NuclideId, EmissionSummary)> = None;

        let mut consider = |parent: NuclideId, em: EmissionSummary| {
            if !is_eligible(em, energy, opts) {
                return;
            }
            let Some(score) = match_score(em, energy, opts.weight_by_intensity) else {
                return;
            };
            if best.is_none_or(|(best_score, _, _)| score < best_score) {
                best = Some((score, parent, em));
            }
        };

        if !opts.match_only_shown || self.selected.is_empty() {
            if let Some(db) = self.db {
                let filter = EmissionFilter {
                    min_intensity_pct: opts
                        .filter_by_intensity_percent
                        .is_finite()
                        .then_some(opts.filter_by_intensity_percent),
                    kinds: opts.photons_only.then_some(EmissionKind::PHOTONS),
                };
                for hit in db.emissions_in_window(energy, opts.window, filter) {
                    if self.overrides.contains_key(&hit.nuclide) {
                        continue;
                    }
                    consider(
                        hit.nuclide,
                        EmissionSummary {
                            energy_kev: hit.emission.energy_kev,
                            intensity_pct: hit.emission.intensity_pct,
                            kind: Some(hit.emission.kind),
                        },
                    );
                }
            }
            for (&id, custom) in &self.overrides {
                for em in custom_emission_summaries(custom) {
                    consider(id, em);
                }
            }
        } else {
            for &id in &self.selected {
                if let Some(view) = self.get_nuclide(id) {
                    for em in view.emissions() {
                        consider(id, em);
                    }
                }
            }
        }

        let (_, parent, closest) = best?;
        let e_val = closest.energy_kev.value;
        if (e_val - 511.0).abs() <= 1e-5f64.mul_add(511.0, 1e-8) {
            return Some(Emission::annihilation());
        }
        Some(closest.to_emission(parent))
    }

    /// Matches a collection of fitted [`Roi`]s to the most frequently matched emission within `energy_search_window` (`keV`).
    pub fn match_roi_to_nuclide<'a, I>(
        &self,
        rois: I,
        energy_search_window: f64,
    ) -> Option<Emission>
    where
        I: IntoIterator<Item = &'a Roi>,
    {
        let opts = MatchOptions {
            window: energy_search_window,
            ..MatchOptions::default()
        };

        let mut counts: HashMap<EmissionKey, (Emission, usize, usize)> = HashMap::new();
        let mut order = 0usize;
        for roi in rois {
            let Some(fit) = &roi.fit else { continue };
            let mu = fit.mu();
            if let Some(e) = self.match_energy_with(mu, opts) {
                let key = EmissionKey::from(&e);
                counts
                    .entry(key)
                    .and_modify(|(_, c, _)| *c += 1)
                    .or_insert((e, 1, order));
            }
            order += 1;
        }

        counts
            .into_values()
            .max_by(|(_, ac, ai), (_, bc, bi)| ac.cmp(bc).then_with(|| bi.cmp(ai)))
            .map(|(e, _, _)| e)
    }

    /// Adds or removes `nuclide` from the selected set and emits [`NuclideLibraryEvent::ViewCheckChanged`].
    pub fn track_selected_nuclide(&mut self, nuclide: NuclideId, show: bool, color: Color) {
        if show {
            self.selected.insert(nuclide);
        } else {
            self.selected.remove(&nuclide);
        }
        self.events
            .push_back(NuclideLibraryEvent::ViewCheckChanged {
                nuclide,
                show,
                color,
            });
    }

    /// Drains and returns all pending [`NuclideLibraryEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<NuclideLibraryEvent> {
        self.events.drain(..).collect()
    }

    fn insert_internal(&mut self, nuclide: CustomNuclide) -> Result<()> {
        let id = nuclide.nuclide;
        if self.overrides.contains_key(&id) {
            return Err(NuclideLibraryError::DuplicateNuclide(id.to_name()));
        }
        self.overrides.insert(id, nuclide);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Matching helpers
// ---------------------------------------------------------------------------

fn custom_emission_summaries(custom: &CustomNuclide) -> impl Iterator<Item = EmissionSummary> + '_ {
    custom.emissions.iter().filter_map(|em| {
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
}

fn is_eligible(e: EmissionSummary, energy: f64, opts: MatchOptions) -> bool {
    if opts.photons_only && e.kind.is_some_and(|k| !k.is_photon()) {
        return false;
    }
    if !e.energy_kev.value.is_finite() || (e.energy_kev.value - energy).abs() >= opts.window {
        return false;
    }
    e.intensity_pct.value > opts.filter_by_intensity_percent
}

/// Lower is better: pure energy distance when `weight_by_intensity` is false,
/// or `(distance + 0.5 keV) / (intensity / 100)^0.35` when true so exact
/// energy matches are never displaced by distant stronger lines, while higher
/// branching ratios still win close tie-breaks.
fn match_score(e: EmissionSummary, target_energy: f64, weight_by_intensity: bool) -> Option<f64> {
    let e_val = e.energy_kev.value;
    if !e_val.is_finite() {
        return None;
    }
    let dist = (e_val - target_energy).abs();
    if !weight_by_intensity {
        return Some(dist);
    }
    let intensity = e.intensity_pct.value;
    if !intensity.is_finite() {
        return None;
    }
    let frac = (intensity * 0.01).max(1e-6);
    Some((dist + 0.5) / frac.powf(0.35))
}

// ---------------------------------------------------------------------------
// Emission hash key
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
struct EmissionKey {
    parent: Option<NuclideId>,
    energy_micro: i64,
    intensity_micro: i64,
}

impl From<&Emission> for EmissionKey {
    fn from(e: &Emission) -> Self {
        let round_micro = |q: Option<&luracs_numerics::Quantity>| {
            q.map(|v| (v.value.mean() * 1e6).round() as i64)
                .unwrap_or(i64::MIN)
        };
        Self {
            parent: e.parent_nuclide,
            energy_micro: round_micro(e.energy_kev.as_ref()),
            intensity_micro: round_micro(e.intensity_percent.as_ref()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iridium::Element;
    use luracs_domain::{kev, percent};
    use luracs_numerics::{Fit, Quantity};

    fn dummy_cs137() -> CustomNuclide {
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        CustomNuclide {
            nuclide: cs137,
            element: Element::Cs,
            daughters: vec![],
            half_life_s: Uncertain::new(9.49e8, 1e6),
            specific_activity_bq_per_g: Uncertain::new(3.21e12, 1e10),
            citation_ref: "Test".into(),
            emissions: vec![Emission {
                parent_nuclide: Some(cs137),
                energy_kev: Some(Quantity::new(661.657, 0.003, kev())),
                intensity_percent: Some(Quantity::new(85.1, 0.2, percent())),
                r#type: Some(EmissionKind::Gamma),
            }],
        }
    }

    #[test]
    fn test_nuclide_library_embedded_query_chains_and_matching() {
        let lib = NuclideLibrary::from_embedded_all();
        let cs = lib.get_nuclide_by_name("Cs-137").unwrap();
        assert!(lib.get_nuclide(cs.id()).is_some());
        assert!(lib.get_nuclide_by_name("InvalidNuclide999").is_none());

        let ids = lib.sorted_nuclide_ids(true);
        assert!(!ids.is_empty());
        let names = lib.sorted_nuclide_names(false);
        assert_eq!(names.len(), lib.sorted_nuclide_ids(false).len());

        // Chains (dynamic via iridium::DecayDb::all())
        assert_eq!(lib.decay_chains().len(), 4);
        assert!(lib.decay_chain_ids("Th-232 -- Chain").is_some());
        let u238_chain = lib.decay_chain_ids("U-238 -- Chain").unwrap();
        assert!(u238_chain.contains(&NuclideId::from_name("Pa-234m").unwrap()));
        assert!(u238_chain.contains(&NuclideId::from_name("Th-230").unwrap()));
        assert!(lib.decay_chain_ids("U-235 -- Chain").is_some());
        assert!(lib.decay_chain_ids("Np-237 -- Chain").is_some());
        assert!(lib.decay_chain_ids("NoSuchChain").is_none());

        // Energy matching via DecayDb::emissions_in_window (in full DB, Ba-137m has the
        // 661.657 keV gamma at 89.9% vs Cs-137 at 85.1%)
        let m662 = lib.match_energy_to_nuclide(661.66).unwrap();
        let ba137m = NuclideId::from_name("Ba-137m").unwrap();
        assert!(
            m662.parent_nuclide == Some(cs.id()) || m662.parent_nuclide == Some(ba137m),
            "expected Cs-137 or Ba-137m, got {:?}",
            m662.parent_nuclide
        );
        assert!(lib.match_energy_to_nuclide(999999.0).is_none());

        // Custom override + 511 keV annihilation special case
        let mut custom = NuclideLibrary::empty();
        let cs_custom = dummy_cs137();
        custom.add_nuclide(cs_custom.clone()).unwrap();
        assert!(matches!(
            custom.add_nuclide(cs_custom.clone()),
            Err(NuclideLibraryError::DuplicateNuclide(_))
        ));

        let na22 = NuclideId::from_name("Na-22").unwrap();
        let ann_nuclide = CustomNuclide {
            nuclide: na22,
            element: Element::Na,
            daughters: vec![],
            half_life_s: Uncertain::new(8.2e7, 0.0),
            specific_activity_bq_per_g: Uncertain::new(2.3e14, 0.0),
            citation_ref: "Test".into(),
            emissions: vec![Emission {
                parent_nuclide: Some(na22),
                energy_kev: Some(Quantity::new(511.0, 0.0, kev())),
                intensity_percent: Some(Quantity::new(180.0, 0.0, percent())),
                r#type: None,
            }],
        };
        custom.add_nuclide(ann_nuclide.clone()).unwrap();

        custom.track_selected_nuclide(ann_nuclide.nuclide, true, Color::RED);
        assert!(custom.selected().contains(&ann_nuclide.nuclide));
        let m511 = custom.match_energy_to_nuclide(511.0).unwrap();
        assert_eq!(m511.parent_nuclide, None);
        assert!(m511.is_annihilation());

        let no_weight = custom.match_energy_with(
            661.66,
            MatchOptions {
                match_only_shown: false,
                window: 10.0,
                weight_by_intensity: false,
                filter_by_intensity_percent: 1.0,
                photons_only: true,
            },
        );
        assert!(no_weight.is_some());

        // Select Cs-137 too so ROI matching at 661.66 keV finds Cs-137
        custom.track_selected_nuclide(cs_custom.nuclide, true, Color::BLUE);

        // ROI matching with tie-break
        let mk_roi = |fit: Option<Fit>| Roi {
            tag: "t".into(),
            alias: "a".into(),
            spectrum: "s".into(),
            roi_bound: (650.0, 670.0),
            region_bound: (640.0, 680.0),
            fit_type: luracs_numerics::FitType::Gaussian,
            bkg_type: luracs_numerics::BkgType::Linear,
            bkg_est_channels: 2,
            fit,
            roi_counts: 0.0,
            live_time: 1.0,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        let r1 = mk_roi(Some(Fit {
            region_lower: None,
            region_upper: None,
            lower: 650.0,
            upper: 670.0,
            peak: luracs_numerics::PeakShape::Gaussian {
                amplitude: 100.0,
                amplitude_err: 0.0,
                center: 661.66,
                center_err: 0.0,
                sigma: 2.0,
                sigma_err: 0.0,
            },
            continuum: luracs_numerics::ContinuumShape::None,
            quality: luracs_numerics::FitQuality::default(),
            bkg_est_channels: 2,
            g: 0.0,
            b: 0.0,
            n: 0.0,
            peak_area: 0.0,
            g_err: 0.0,
            b_err: 0.0,
            n_err: 0.0,
            peak_area_err: 0.0,
        }));
        let r2 = mk_roi(None);
        let matched = custom.match_roi_to_nuclide([&r1, &r2], 10.0).unwrap();
        assert_eq!(matched.parent_nuclide, Some(cs_custom.nuclide));

        custom.track_selected_nuclide(ann_nuclide.nuclide, false, Color::RED);
        assert!(!custom.selected().contains(&ann_nuclide.nuclide));
        assert_eq!(custom.drain_events().len(), 3);
    }

    #[test]
    fn match_energy_prefers_close_true_peak_over_distant_stronger_line() {
        let mut lib = NuclideLibrary::from_embedded_all();
        for name in ["Bi-214", "Cs-137", "K-40", "Eu-152"] {
            let id = NuclideId::from_name(name).unwrap();
            lib.track_selected_nuclide(id, true, Color::WHITE);
        }
        let opts = MatchOptions {
            window: 75.0,
            ..MatchOptions::default()
        };
        let m609 = lib.match_energy_with(609.0, opts).unwrap();
        assert_eq!(
            m609.parent_nuclide,
            Some(NuclideId::from_name("Bi-214").unwrap()),
            "609 keV should match Bi-214, not distant Cs-137"
        );
        let m1455 = lib.match_energy_with(1455.0, opts).unwrap();
        assert_eq!(
            m1455.parent_nuclide,
            Some(NuclideId::from_name("K-40").unwrap()),
            "1455 keV should match K-40, not distant Eu-152"
        );
    }

    #[test]
    fn custom_override_shadows_embedded_record_without_duplicates() {
        let mut lib = NuclideLibrary::from_embedded_all();
        let base_count = lib.sorted_nuclide_ids(false).len();
        let cs137 = NuclideId::from_name("Cs-137").unwrap();

        let mut custom_cs = dummy_cs137();
        custom_cs.citation_ref = "CustomOverride".into();
        custom_cs.emissions = vec![Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(Quantity::new(777.77, 0.01, kev())),
            intensity_percent: Some(Quantity::new(99.0, 0.1, percent())),
            r#type: Some(EmissionKind::Gamma),
        }];
        lib.add_nuclide(custom_cs).unwrap();

        // Count must stay identical (no duplicate Cs-137 ID)
        let ids = lib.sorted_nuclide_ids(false);
        assert_eq!(ids.len(), base_count);
        assert_eq!(ids.iter().filter(|&&id| id == cs137).count(), 1);

        // Lookup returns the custom override
        let view = lib.get_nuclide(cs137).unwrap();
        assert_eq!(view.citation(), "CustomOverride");
        assert!(view.as_embedded().is_none());

        // Energy window query finds the custom 777.77 keV line and NOT the shadowed 661.66 keV line
        let hits_777 = lib.emissions_in_window(777.77, 0.5, Some(50.0), true);
        assert!(hits_777.iter().any(|(id, _, _)| *id == cs137));
        let hits_662 = lib.emissions_in_window(661.66, 0.5, Some(50.0), true);
        assert!(hits_662.iter().all(|(id, _, _)| *id != cs137));
    }
}
