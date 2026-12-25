//! Nuclide decay library backed lazily by `iridium::DecayDb::all()` with runtime JSON overrides.
//!
//! Supports energy-to-nuclide matching, decay-chain traversal, emission-window
//! queries, and tracked nuclide overlay events via [`NuclideLibraryEvent`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::OnceLock;

use iridium::{DataSource, DecayDb, EmissionFilter, EmissionKind, NuclideId, Uncertain};
use luracs_domain::{Color, CustomNuclide, Emission, EmissionSummary, NuclideView, Roi};
use luracs_io::{NuclideLoadError, load_nuclide_data};
use thiserror::Error;

/// Curated list of commonly measured industrial, calibration, NORM, and medical radionuclides.
const COMMON_NUCLIDE_NAMES: &[&str] = &[
    "Am-241", "Ba-133", "Co-57", "Co-60", "Cs-134", "Cs-137", "Eu-152", "Eu-154", "Gd-153",
    "Ir-192", "Na-22", "Se-75", "K-40", "U-235", "U-238", "Th-232", "Th-234", "Pa-234m", "Ra-226",
    "Pb-214", "Bi-214", "Pb-210", "Ra-228", "Ac-228", "Ra-224", "Pb-212", "Bi-212", "Tl-208",
    "Rn-222", "F-18", "Ga-68", "Tc-99m", "Mo-99", "I-123", "I-125", "I-131", "In-111", "Ga-67",
    "Lu-176", "Lu-177", "Sm-153", "Y-90", "Zr-89",
];

static COMMON_NUCLIDE_IDS: OnceLock<HashSet<NuclideId>> = OnceLock::new();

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

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
struct EmissionKey {
    energy_micro_bits: Option<u64>,
    intensity_micro_bits: Option<u64>,
    parent: Option<NuclideId>,
}

/// Configuration for energy-to-nuclide matching in [`NuclideLibrary::match_energy_with`].
#[derive(Debug, Clone, Copy)]
pub struct MatchOptions {
    /// Minimum branching intensity percentage (`> filter_by_intensity_percent`); defaults to `-inf`.
    pub filter_by_intensity_percent: f64,
    /// When `true` and the selected set is non-empty, restricts matching to selected nuclides.
    pub match_only_shown: bool,
    /// When `true` (default), restricts matching to photon emissions (`Gamma`, `XRay`, `Annihilation`).
    pub photons_only: bool,
    /// When `true`, weights candidate scores by branching intensity in addition to energy distance.
    pub weight_by_intensity: bool,
    /// Half-width energy search window in `keV` (must be positive).
    pub window: f64,
}

/// Lazy nuclide library combining the embedded `iridium::DecayDb` with runtime custom overrides.
#[derive(Debug)]
pub struct NuclideLibrary {
    db: Option<&'static DecayDb>,
    events: VecDeque<NuclideLibraryEvent>,
    // INVARIANT: Runtime `overrides` always shadow embedded `DecayDb` records for the same `NuclideId`.
    overrides: HashMap<NuclideId, CustomNuclide>,
    selected: HashSet<NuclideId>,
}

/// Error returned when loading or inserting custom nuclide records into [`NuclideLibrary`].
#[derive(Debug, Error)]
pub enum NuclideLibraryError {
    /// Custom nuclide with the same [`NuclideId`] is already present in the override table.
    #[error("nuclide {0:?} is already present in the library")]
    DuplicateNuclide(String),

    /// Supplied string could not be parsed into a valid [`NuclideId`].
    #[error("invalid nuclide name {0:?}")]
    InvalidNuclideName(String),

    /// Underlying JSON nuclide file load or parse failure.
    #[error("failed to load nuclide data: {0}")]
    Load(#[from] NuclideLoadError),
}

/// Events emitted by [`NuclideLibrary`] when the visible nuclide overlay selection changes.
#[derive(Debug, Clone, Copy)]
pub enum NuclideLibraryEvent {
    /// Emitted by [`NuclideLibrary::track_selected_nuclide`] when a nuclide overlay is toggled.
    ViewCheckChanged {
        /// Toggled nuclide identifier.
        nuclide: NuclideId,
        /// `true` if the nuclide's emission lines should be shown, `false` to hide.
        show: bool,
        /// Requested display color for the emission markers.
        color: Color,
    },
}

/// Convenience result alias for [`NuclideLibrary`] operations.
pub type NuclideLibraryResult<T> = Result<T, NuclideLibraryError>;

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            filter_by_intensity_percent: f64::NEG_INFINITY,
            match_only_shown: true,
            photons_only: true,
            weight_by_intensity: true,
            window: 50.0_f64,
        }
    }
}

impl From<&Emission> for EmissionKey {
    fn from(emission: &Emission) -> Self {
        let round_micro_bits = |qty: Option<&luracs_numerics::Quantity>| {
            let val = qty?.value.mean();
            if !val.is_finite() {
                return None;
            }
            let rounded = (val * 1e6_f64).round() + 0.0_f64;
            Some(rounded.to_bits())
        };
        Self {
            energy_micro_bits: round_micro_bits(emission.energy_kev.as_ref()),
            intensity_micro_bits: round_micro_bits(emission.intensity_percent.as_ref()),
            parent: emission.parent_nuclide,
        }
    }
}

impl NuclideLibrary {
    /// Inserts a custom nuclide override into the runtime override table.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::DuplicateNuclide`] if `nuclide.nuclide` is already
    /// present in the override table.
    pub fn add_nuclide(&mut self, nuclide: CustomNuclide) -> NuclideLibraryResult<()> {
        self.insert_internal(nuclide)
    }

    fn collect_embedded_window_emissions(
        &self,
        center_kev: f64,
        half_width_kev: f64,
        min_intensity_pct: Option<f64>,
        photons_only: bool,
        out: &mut Vec<(NuclideId, DataSource, EmissionSummary)>,
    ) {
        let Some(db) = self.db else {
            return;
        };
        let filter = EmissionFilter {
            min_intensity_pct,
            kinds: photons_only.then_some(EmissionKind::PHOTONS),
        };
        for hit in db.emissions_in_window(center_kev, half_width_kev, filter) {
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

    fn collect_override_window_emissions(
        &self,
        center_kev: f64,
        half_width_kev: f64,
        min_intensity_pct: Option<f64>,
        photons_only: bool,
        out: &mut Vec<(NuclideId, DataSource, EmissionSummary)>,
    ) {
        for id in self.sorted_override_ids() {
            let Some(custom) = self.overrides.get(&id) else {
                continue;
            };
            for em in custom_emission_summaries(custom) {
                if emission_matches_window(
                    em,
                    center_kev,
                    half_width_kev,
                    min_intensity_pct,
                    photons_only,
                ) {
                    out.push((id, DataSource::Ensdf, em));
                }
            }
        }
    }

    /// Returns the lazily parsed set of curated common radionuclide IDs.
    #[must_use]
    pub fn common_nuclide_ids() -> &'static HashSet<NuclideId> {
        COMMON_NUCLIDE_IDS.get_or_init(|| {
            COMMON_NUCLIDE_NAMES
                .iter()
                .filter_map(|name| NuclideId::from_name(name).ok())
                .collect()
        })
    }

    /// Resolves a named decay chain dynamically via `iridium::DecayDb::all().decay_chain_with_isomers`.
    #[must_use]
    pub fn decay_chain_ids(&self, chain_name: &str) -> Option<Vec<NuclideId>> {
        let &(_, root_name) = DECAY_CHAINS
            .iter()
            .find(|&&(label, _)| label == chain_name)?;
        let root = NuclideId::from_name(root_name).ok()?;
        Some(self.decay_chain_ids_for(root))
    }

    /// Walks the decay chain (including metastable isomers such as `Pa-234m`, `Ba-137m`, and `Tc-99m`)
    /// starting from `parent`.
    #[must_use]
    pub fn decay_chain_ids_for(&self, parent: NuclideId) -> Vec<NuclideId> {
        DecayDb::all().decay_chain_with_isomers(parent, 0.01_f64)
    }

    /// Returns the static catalog of named decay series `(display_label, root_nuclide_name)`.
    #[must_use]
    pub const fn decay_chains(&self) -> &'static [(&'static str, &'static str)] {
        DECAY_CHAINS
    }

    /// Drains and returns all pending [`NuclideLibraryEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<NuclideLibraryEvent> {
        self.events.drain(..).collect()
    }

    /// Queries all discrete emissions within `center_kev ± half_width_kev`, merging the
    /// embedded `DecayDb` with runtime overrides (which shadow embedded records).
    #[must_use]
    pub fn emissions_in_window(
        &self,
        center_kev: f64,
        half_width_kev: f64,
        min_intensity_pct: Option<f64>,
        photons_only: bool,
    ) -> Vec<(NuclideId, DataSource, EmissionSummary)> {
        let hw = half_width_kev.abs();
        let mut out = Vec::new();
        self.collect_embedded_window_emissions(
            center_kev,
            hw,
            min_intensity_pct,
            photons_only,
            &mut out,
        );
        self.collect_override_window_emissions(
            center_kev,
            hw,
            min_intensity_pct,
            photons_only,
            &mut out,
        );
        out
    }

    /// Creates an empty [`NuclideLibrary`] with no embedded database and no overrides.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            db: None,
            events: VecDeque::new(),
            overrides: HashMap::new(),
            selected: HashSet::new(),
        }
    }

    /// Creates a [`NuclideLibrary`] lazily backed by the embedded `iridium::DecayDb::all()` dataset.
    #[must_use]
    pub fn from_embedded_all() -> Self {
        Self {
            db: Some(DecayDb::all()),
            events: VecDeque::new(),
            overrides: HashMap::new(),
            selected: HashSet::new(),
        }
    }

    /// Creates a [`NuclideLibrary`] backed by `iridium::DecayDb::all()` overlaid with any
    /// `*.json` custom nuclide files found in `nuclide_data_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::Load`] if reading or parsing a `*.json` file in
    /// `nuclide_data_dir` fails.
    pub fn from_embedded_with_dir(nuclide_data_dir: &Path) -> NuclideLibraryResult<Self> {
        let mut lib = Self::from_embedded_all();
        if nuclide_data_dir.is_dir() {
            let pattern = nuclide_data_dir.join("*.json");
            let pattern = pattern.to_string_lossy().into_owned();
            for custom in load_nuclide_data(&pattern)? {
                lib.overrides.insert(custom.nuclide, custom);
            }
        }
        Ok(lib)
    }

    /// Looks up a nuclide by canonical [`NuclideId`], preferring any runtime override.
    #[must_use]
    pub fn get_nuclide(&self, id: NuclideId) -> Option<NuclideView<'_>> {
        if let Some(custom) = self.overrides.get(&id) {
            return Some(NuclideView::Custom(custom));
        }
        self.db.and_then(|db| db.get(id)).map(NuclideView::Embedded)
    }

    /// Looks up a nuclide by any accepted spelling (`"U-238"`, `"U238"`, `"Am242m"`, etc.).
    #[must_use]
    pub fn get_nuclide_by_name(&self, name: &str) -> Option<NuclideView<'_>> {
        let id = NuclideId::from_name(name).ok()?;
        self.get_nuclide(id)
    }

    /// Returns `true` if `id` is present in the runtime custom override table.
    #[must_use]
    pub fn has_override(&self, id: NuclideId) -> bool {
        self.overrides.contains_key(&id)
    }

    fn insert_internal(&mut self, nuclide: CustomNuclide) -> NuclideLibraryResult<()> {
        let id = nuclide.nuclide;
        if self.overrides.contains_key(&id) {
            return Err(NuclideLibraryError::DuplicateNuclide(id.to_name()));
        }
        self.overrides.insert(id, nuclide);
        Ok(())
    }

    /// Returns `true` if `id` is in the curated common radionuclides list ([`COMMON_NUCLIDE_NAMES`]).
    #[must_use]
    pub fn is_common_nuclide(id: NuclideId) -> bool {
        Self::common_nuclide_ids().contains(&id)
    }

    /// Loads only `*.json` custom nuclide files under `nuclide_data_dir` without the embedded DB.
    ///
    /// # Errors
    ///
    /// Returns [`NuclideLibraryError::Load`] if loading files fails, or
    /// [`NuclideLibraryError::DuplicateNuclide`] if two files define the same [`NuclideId`].
    pub fn load_from_dir(nuclide_data_dir: &Path) -> NuclideLibraryResult<Self> {
        let pattern = nuclide_data_dir.join("*.json");
        let pattern = pattern.to_string_lossy().into_owned();
        let nuclides = load_nuclide_data(&pattern)?;

        let mut lib = Self::empty();
        for custom in nuclides {
            lib.insert_internal(custom)?;
        }
        tracing::info!(
            dir = %nuclide_data_dir.display(),
            count = lib.overrides.len(),
            "Loaded custom nuclide library"
        );
        Ok(lib)
    }

    fn match_embedded_candidates(
        &self,
        energy: f64,
        opts: MatchOptions,
        best: &mut Option<(f64, NuclideId, EmissionSummary)>,
    ) {
        let Some(db) = self.db else {
            return;
        };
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
            consider_match_candidate(
                hit.nuclide,
                EmissionSummary {
                    energy_kev: hit.emission.energy_kev,
                    intensity_pct: hit.emission.intensity_pct,
                    kind: Some(hit.emission.kind),
                },
                energy,
                opts,
                best,
            );
        }
    }

    /// Returns the best matching emission within the default search window of `energy` (`keV`).
    ///
    /// A match within `isclose` tolerance of `511.0 keV` is normalized to
    /// [`Emission::annihilation`].
    #[must_use]
    pub fn match_energy_to_nuclide(&self, energy: f64) -> Option<Emission> {
        self.match_energy_with(energy, MatchOptions::default())
    }

    /// Returns the best matching emission for `energy` (`keV`) under custom [`MatchOptions`].
    #[must_use]
    pub fn match_energy_with(&self, energy: f64, opts: MatchOptions) -> Option<Emission> {
        let mut best: Option<(f64, NuclideId, EmissionSummary)> = None;

        if !opts.match_only_shown || self.selected.is_empty() {
            self.match_embedded_candidates(energy, opts, &mut best);
            self.match_override_candidates(energy, opts, &mut best);
        } else {
            self.match_selected_candidates(energy, opts, &mut best);
        }

        let (_, parent, closest) = best?;
        let e_val = closest.energy_kev.value;
        if (e_val - 511.0_f64).abs() <= 1e-5_f64.mul_add(511.0_f64, 1e-8_f64) {
            return Some(Emission::annihilation());
        }
        Some(closest.to_emission(parent))
    }

    fn match_override_candidates(
        &self,
        energy: f64,
        opts: MatchOptions,
        best: &mut Option<(f64, NuclideId, EmissionSummary)>,
    ) {
        for id in self.sorted_override_ids() {
            let Some(custom) = self.overrides.get(&id) else {
                continue;
            };
            for em in custom_emission_summaries(custom) {
                consider_match_candidate(id, em, energy, opts, best);
            }
        }
    }

    /// Matches a group of fitted ROIs to the most common emission across their peak centroids
    /// within `energy_search_window` (`keV`).
    pub fn match_roi_to_nuclide<'roi, I>(
        &self,
        rois: I,
        energy_search_window: f64,
    ) -> Option<Emission>
    where
        I: IntoIterator<Item = &'roi Roi>,
    {
        let opts = MatchOptions {
            window: energy_search_window,
            ..MatchOptions::default()
        };

        let mut counts: HashMap<EmissionKey, (Emission, usize, usize)> = HashMap::new();
        let mut order = 0_usize;
        for roi in rois {
            let Some(fit) = &roi.fit else { continue };
            let mu = fit.mu();
            if let Some(emission) = self.match_energy_with(mu, opts) {
                let key = EmissionKey::from(&emission);
                counts
                    .entry(key)
                    .and_modify(|(_, count, _)| *count = count.saturating_add(1))
                    .or_insert((emission, 1, order));
            }
            order = order.saturating_add(1);
        }

        counts
            .into_values()
            .max_by(|(_, ac, ai), (_, bc, bi)| ac.cmp(bc).then_with(|| bi.cmp(ai)))
            .map(|(emission, _, _)| emission)
    }

    fn match_selected_candidates(
        &self,
        energy: f64,
        opts: MatchOptions,
        best: &mut Option<(f64, NuclideId, EmissionSummary)>,
    ) {
        let mut selected_ids: Vec<NuclideId> = self.selected.iter().copied().collect();
        selected_ids.sort_by_key(|id| id.to_name());
        for id in selected_ids {
            let Some(view) = self.get_nuclide(id) else {
                continue;
            };
            for em in view.emissions() {
                consider_match_candidate(id, em, energy, opts, best);
            }
        }
    }

    /// Returns the set of nuclides currently toggled visible for plot overlays.
    #[must_use]
    pub const fn selected(&self) -> &HashSet<NuclideId> {
        &self.selected
    }

    /// Returns all available [`NuclideId`]s sorted by mass number `A`, optionally filtered
    /// to nuclides with at least one photon emission.
    #[must_use]
    pub fn sorted_nuclide_ids(&self, require_photon_emissions: bool) -> Vec<NuclideId> {
        let capacity = self
            .db
            .map_or(0, DecayDb::len)
            .saturating_add(self.overrides.len());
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
        for id in self.sorted_override_ids() {
            if let Some(custom) = self.overrides.get(&id)
                && (!require_photon_emissions || custom.emissions.iter().any(Emission::is_photon))
            {
                ids.push(id);
            }
        }

        ids.sort_by_key(|id| id.a());
        ids
    }

    /// Returns canonical display names (e.g. `"U-238"`, `"Tc-99m"`) sorted by mass number `A`.
    #[must_use]
    pub fn sorted_nuclide_names(&self, require_photon_emissions: bool) -> Vec<String> {
        self.sorted_nuclide_ids(require_photon_emissions)
            .into_iter()
            .map(NuclideId::to_name)
            .collect()
    }

    fn sorted_override_ids(&self) -> Vec<NuclideId> {
        let mut override_ids: Vec<NuclideId> = self.overrides.keys().copied().collect();
        override_ids.sort_by_key(|id| id.to_name());
        override_ids
    }

    /// Adds or removes `nuclide` from the visible overlay set and emits
    /// [`NuclideLibraryEvent::ViewCheckChanged`].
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
}

impl Default for NuclideLibrary {
    fn default() -> Self {
        Self::from_embedded_all()
    }
}

fn consider_match_candidate(
    parent: NuclideId,
    em: EmissionSummary,
    energy: f64,
    opts: MatchOptions,
    best: &mut Option<(f64, NuclideId, EmissionSummary)>,
) {
    if !is_eligible(em, energy, opts) {
        return;
    }
    let Some(score) = match_score(em, energy, opts.weight_by_intensity) else {
        return;
    };
    if best.is_none_or(|(best_score, _, _)| score < best_score) {
        *best = Some((score, parent, em));
    }
}

fn custom_emission_summaries(custom: &CustomNuclide) -> impl Iterator<Item = EmissionSummary> + '_ {
    custom.emissions.iter().filter_map(|em| {
        let energy_qty = em.energy_kev.as_ref()?;
        let intensity_qty = em.intensity_percent.as_ref();
        Some(EmissionSummary {
            energy_kev: Uncertain::new(energy_qty.value.mean(), energy_qty.value.std_dev()),
            intensity_pct: intensity_qty.map_or(Uncertain::exact(0.0_f64), |qty| {
                Uncertain::new(qty.value.mean(), qty.value.std_dev())
            }),
            kind: em.r#type,
        })
    })
}

fn emission_matches_window(
    em: EmissionSummary,
    center_kev: f64,
    half_width_kev: f64,
    min_intensity_pct: Option<f64>,
    photons_only: bool,
) -> bool {
    if !em.energy_kev.value.is_finite()
        || (em.energy_kev.value - center_kev).abs() > half_width_kev
    {
        return false;
    }
    if photons_only && !em.is_photon() {
        return false;
    }
    min_intensity_pct.is_none_or(|min_i| em.intensity_pct.value >= min_i)
}

fn is_eligible(emission: EmissionSummary, energy: f64, opts: MatchOptions) -> bool {
    if opts.photons_only && emission.kind.is_some_and(|kind| !kind.is_photon()) {
        return false;
    }
    if !emission.energy_kev.value.is_finite()
        || (emission.energy_kev.value - energy).abs() >= opts.window
    {
        return false;
    }
    emission.intensity_pct.value > opts.filter_by_intensity_percent
}

/// Lower is better: pure energy distance when `weight_by_intensity` is false,
/// or `(distance + 0.5 keV) / (intensity / 100)^0.35` when true so exact
/// energy matches are never displaced by distant stronger lines, while higher
/// branching ratios still win close tie-breaks.
fn match_score(
    emission: EmissionSummary,
    target_energy: f64,
    weight_by_intensity: bool,
) -> Option<f64> {
    let e_val = emission.energy_kev.value;
    if !e_val.is_finite() {
        return None;
    }
    let dist = (e_val - target_energy).abs();
    if !weight_by_intensity {
        return Some(dist);
    }
    let intensity = emission.intensity_pct.value;
    if !intensity.is_finite() {
        return None;
    }
    let frac = (intensity * 0.01_f64).max(1e-6_f64);
    Some((dist + 0.5_f64) / frac.powf(0.35_f64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iridium::Element;
    use luracs_domain::{kev, percent};
    use luracs_numerics::{Fit, Quantity};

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
        let hits_777 = lib.emissions_in_window(777.77_f64, 0.5_f64, Some(50.0_f64), true);
        assert!(hits_777.iter().any(|(id, _, _)| *id == cs137));
        let hits_662 = lib.emissions_in_window(661.66_f64, 0.5_f64, Some(50.0_f64), true);
        assert!(hits_662.iter().all(|(id, _, _)| *id != cs137));
    }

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
    fn match_energy_prefers_close_true_peak_over_distant_stronger_line() {
        let mut lib = NuclideLibrary::from_embedded_all();
        for name in ["Bi-214", "Cs-137", "K-40", "Eu-152"] {
            let id = NuclideId::from_name(name).unwrap();
            lib.track_selected_nuclide(id, true, Color::WHITE);
        }
        let opts = MatchOptions {
            window: 75.0_f64,
            ..MatchOptions::default()
        };
        let m609 = lib.match_energy_with(609.0_f64, opts).unwrap();
        assert_eq!(
            m609.parent_nuclide,
            Some(NuclideId::from_name("Bi-214").unwrap()),
            "609 keV should match Bi-214, not distant Cs-137"
        );
        let m1455 = lib.match_energy_with(1455.0_f64, opts).unwrap();
        assert_eq!(
            m1455.parent_nuclide,
            Some(NuclideId::from_name("K-40").unwrap()),
            "1455 keV should match K-40, not distant Eu-152"
        );
    }

    #[test]
    fn nuclide_library_embedded_query_and_chains() {
        let lib = NuclideLibrary::from_embedded_all();
        let cs = lib.get_nuclide_by_name("Cs-137").unwrap();
        assert!(lib.get_nuclide(cs.id()).is_some());
        assert!(lib.get_nuclide_by_name("InvalidNuclide999").is_none());

        let ids = lib.sorted_nuclide_ids(true);
        assert_ne!(ids.len(), 0);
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
        let m662 = lib.match_energy_to_nuclide(661.66_f64).unwrap();
        let ba137m = NuclideId::from_name("Ba-137m").unwrap();
        assert!(
            m662.parent_nuclide == Some(cs.id()) || m662.parent_nuclide == Some(ba137m),
            "expected Cs-137 or Ba-137m, got {:?}",
            m662.parent_nuclide
        );
        assert!(lib.match_energy_to_nuclide(999_999.0_f64).is_none());
    }

    #[test]
    fn nuclide_library_custom_overrides_and_roi_matching() {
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
            half_life_s: Uncertain::new(8.2e7_f64, 0.0_f64),
            specific_activity_bq_per_g: Uncertain::new(2.3e14_f64, 0.0_f64),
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
        let m511 = custom.match_energy_to_nuclide(511.0_f64).unwrap();
        assert_eq!(m511.parent_nuclide, None);
        assert!(m511.is_annihilation());

        let no_weight = custom.match_energy_with(
            661.66_f64,
            MatchOptions {
                match_only_shown: false,
                window: 10.0_f64,
                weight_by_intensity: false,
                filter_by_intensity_percent: 1.0_f64,
                photons_only: true,
            },
        );
        assert!(no_weight.is_some());

        // Select Cs-137 too so ROI matching at 661.66 keV finds Cs-137
        custom.track_selected_nuclide(cs_custom.nuclide, true, Color::BLUE);

        let mk_roi = |fit: Option<Fit>| Roi {
            tag: "t".into(),
            alias: "a".into(),
            spectrum: "s".into(),
            roi_bound: (650.0_f64, 670.0_f64),
            region_bound: (640.0_f64, 680.0_f64),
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
                amplitude: 100.0_f64,
                amplitude_err: 0.0_f64,
                center: 661.66_f64,
                center_err: 0.0_f64,
                sigma: 2.0_f64,
                sigma_err: 0.0_f64,
            },
            continuum: luracs_numerics::ContinuumShape::None,
            quality: luracs_numerics::FitQuality::default(),
            bkg_est_channels: 2,
            gross_counts: 0.0,
            bkg_counts: 0.0,
            n: 0.0,
            peak_area: 0.0,
            g_err: 0.0,
            b_err: 0.0,
            n_err: 0.0,
            peak_area_err: 0.0,
        }));
        let r2 = mk_roi(None);
        let matched = custom.match_roi_to_nuclide([&r1, &r2], 10.0_f64).unwrap();
        assert_eq!(matched.parent_nuclide, Some(cs_custom.nuclide));

        custom.track_selected_nuclide(ann_nuclide.nuclide, false, Color::RED);
        assert!(!custom.selected().contains(&ann_nuclide.nuclide));
        assert_eq!(custom.drain_events().len(), 3);
    }

    #[test]
    fn common_nuclide_list_parses_and_exists_in_embedded_db() {
        let lib = NuclideLibrary::from_embedded_all();
        let common = NuclideLibrary::common_nuclide_ids();
        assert_eq!(common.len(), COMMON_NUCLIDE_NAMES.len());
        assert_eq!(common.len(), 43);

        for name in COMMON_NUCLIDE_NAMES {
            let id = NuclideId::from_name(name).unwrap();
            assert!(
                NuclideLibrary::is_common_nuclide(id),
                "{name} must be marked common"
            );
            assert!(
                lib.get_nuclide(id).is_some(),
                "{name} must exist in embedded DecayDb"
            );
        }

        let extended_id = NuclideId::from_name("Ba-137m").unwrap();
        assert!(!NuclideLibrary::is_common_nuclide(extended_id));
    }
}
