//! Library of nuclide records with energy-to-nuclide matching and
//! multi-nuclide emission lookup.
//!
//! Direct port of `luracs.clients.nuclide_library.NuclideLibrary`.
//! Qt signals → `VecDeque<NuclideLibraryEvent>` (same pattern as
//! `Settings` / `InstrumentLibrary`).
//!
//! Deviations from Python:
//! - Library keys are `NuclideId` rather than the original JSON string.
//!   `get_nuclide_by_name` accepts any spelling (`"U-238"`, `"U238"`,
//!   `"U238m"`) via `NuclideId::from_name`.
//! - `match_roi_to_nuclide` takes a slice of ROIs instead of reaching into
//!   the spectrum manager, decoupling the library from the UI.
//! - `most_common(1)` on ties keeps the first-encountered match (Python's
//!   `Counter` behaviour), reproduced via a first-seen index.
//! - Emissions without a `parent_nuclide` or `energy_kev` are silently
//!   ineligible for matching (Python's frozen dataclass guarantees those
//!   fields are set; our `Option<Quantity>` allows placeholders).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use iridium::{DecayDb, NuclideId};
use luracs_domain::Color;
use thiserror::Error;

use luracs_domain::{Emission, EmissionType, Nuclide, Roi};
use luracs_io::{NuclideLoadError, load_nuclide_data};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum NuclideLibraryError {
    #[error("failed to load nuclide data: {0}")]
    Load(#[from] NuclideLoadError),

    #[error("nuclide {0:?} is already present in the library")]
    DuplicateNuclide(String),

    #[error("invalid nuclide name {0:?}")]
    InvalidNuclideName(String),
}

pub type Result<T> = std::result::Result<T, NuclideLibraryError>;

// ---------------------------------------------------------------------------
// Events (replace Qt signals)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum NuclideLibraryEvent {
    /// Emitted from `track_selected_nuclide`. `color` is passed through
    /// unchanged so the plot can draw emission lines in the requested hue.
    ViewCheckChanged {
        nuclide: NuclideId,
        show: bool,
        color: Color,
    },
}

// ---------------------------------------------------------------------------
// Match options
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct MatchOptions {
    /// If true and the selection is non-empty, only match against selected
    /// nuclides. Falls through to "all nuclides" when nothing is selected.
    pub match_only_shown: bool,
    /// Energy search window in keV (must be > 0).
    pub window: f64,
    /// Weight each emission's effective energy by `intensity^0.7` before
    /// comparing (matches Python's heuristic).
    pub weight_by_intensity: bool,
    /// Reject emissions with intensity at or below this value. Default
    /// `-inf` keeps everything.
    pub filter_by_intensity_percent: f64,
    /// When true (default), restrict energy matching to photon emissions
    /// (`Gamma`, `XRay`, `Annihilation`) and untyped test emissions (`None`).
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

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

pub struct NuclideLibrary {
    nuclides: HashMap<NuclideId, Nuclide>,
    selected: HashSet<NuclideId>,
    events: VecDeque<NuclideLibraryEvent>,
}

impl NuclideLibrary {
    /// Load all evaluated nuclides from the embedded `iridium::DecayDb::all()` dataset
    /// (4,170 nuclides including 787 isomers from LNHB/DDEP + IAEA ENSDF/NUBASE2020).
    pub fn from_embedded_all() -> Self {
        let db = DecayDb::all();
        let mut nuclides = HashMap::with_capacity(db.len());
        for rec in db.iter() {
            nuclides.insert(rec.id(), Nuclide::from_decay_record(rec));
        }
        Self {
            nuclides,
            selected: HashSet::new(),
            events: VecDeque::new(),
        }
    }

    /// Load the embedded `iridium::DecayDb::all()` dataset and optionally overlay any
    /// custom `*.json` nuclide definitions found in `nuclide_data_dir`.
    pub fn from_embedded_with_dir(nuclide_data_dir: &Path) -> Result<Self> {
        let mut lib = Self::from_embedded_all();
        if nuclide_data_dir.is_dir() {
            let pattern = nuclide_data_dir.join("*.json");
            let pattern = pattern.to_string_lossy().to_string();
            for n in load_nuclide_data(&pattern)? {
                lib.nuclides.insert(n.nuclide, n);
            }
        }
        Ok(lib)
    }

    /// Load every `*.json` under `nuclide_data_dir`.
    ///
    /// Equivalent to `NuclideLibrary(spectrum_manager)` at the Python level,
    /// minus the manager dependency.
    pub fn load_from_dir(nuclide_data_dir: &Path) -> Result<Self> {
        let pattern = nuclide_data_dir.join("*.json");
        let pattern = pattern.to_string_lossy().to_string();
        let nuclides = load_nuclide_data(&pattern)?;

        let mut lib = Self {
            nuclides: HashMap::new(),
            selected: HashSet::new(),
            events: VecDeque::new(),
        };
        for n in nuclides {
            lib.insert_internal(n)?;
        }
        tracing::info!(
            dir = %nuclide_data_dir.display(),
            count = lib.nuclides.len(),
            "Loaded nuclide library"
        );
        Ok(lib)
    }
    /// Create an empty library. Useful for tests and dynamic building.
    pub fn empty() -> Self {
        Self {
            nuclides: HashMap::new(),
            selected: HashSet::new(),
            events: VecDeque::new(),
        }
    }
    /// Public insertion. Errors if `nuclide.nuclide` is already present.
    pub fn add_nuclide(&mut self, nuclide: Nuclide) -> Result<()> {
        self.insert_internal(nuclide)
    }
    pub fn get_nuclide(&self, id: NuclideId) -> Option<&Nuclide> {
        self.nuclides.get(&id)
    }
    /// Look up by any accepted spelling (`"U-238"`, `"U238"`, `"Am242m"`, …).
    pub fn get_nuclide_by_name(&self, name: &str) -> Option<&Nuclide> {
        let id = NuclideId::from_name(name).ok()?;
        self.nuclides.get(&id)
    }
    /// Sort nuclide IDs by mass number. If `require_photon_emissions` is
    /// true, only nuclides with at least one photon emission (`Gamma`, `XRay`,
    /// `Annihilation`) are returned.
    pub fn sorted_nuclide_ids(&self, require_photon_emissions: bool) -> Vec<NuclideId> {
        let mut ids: Vec<NuclideId> = self
            .nuclides
            .iter()
            .filter(|(_, n)| {
                !require_photon_emissions
                    || n.emissions.iter().any(|e| {
                        matches!(
                            e.r#type,
                            Some(
                                EmissionType::Gamma
                                    | EmissionType::XRay
                                    | EmissionType::Annihilation
                            )
                        )
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        ids.sort_by_key(|id| id.a());
        ids
    }
    /// Convenience wrapper that returns the display names (canonical form,
    /// e.g. `"U238"`, `"Tc99m"`).
    pub fn sorted_nuclide_names(&self, require_photon_emissions: bool) -> Vec<String> {
        self.sorted_nuclide_ids(require_photon_emissions)
            .into_iter()
            .map(|id| id.to_name())
            .collect()
    }
    pub fn all_emissions(&self) -> impl Iterator<Item = &Emission> {
        self.nuclides.values().flat_map(|n| n.emissions.iter())
    }
    pub const fn selected(&self) -> &HashSet<NuclideId> {
        &self.selected
    }
    pub const fn decay_chains(&self) -> &'static [(&'static str, &'static str)] {
        DECAY_CHAINS
    }
    /// Dynamically walk the full decay chain (including metastable isomers such as
    /// `Pa-234m`, `Ba-137m`, `Tc-99m`) starting from `parent` via `iridium::DecayDb::all()`.
    pub fn decay_chain_ids_for(&self, parent: NuclideId) -> Vec<NuclideId> {
        DecayDb::all().decay_chain_with_isomers(parent, 0.01)
    }

    /// Resolve a named decay chain dynamically via `iridium::DecayDb::all().decay_chain_with_isomers`.
    pub fn decay_chain_ids(&self, chain_name: &str) -> Option<Vec<NuclideId>> {
        let (_, root_name) = DECAY_CHAINS.iter().find(|(n, _)| *n == chain_name)?;
        let root = NuclideId::from_name(root_name).ok()?;
        Some(self.decay_chain_ids_for(root))
    }
    /// Return the single best matching emission within `opts.window` keV of
    /// `energy`, or `None` if there are no eligible candidates.
    ///
    /// A match within `isclose` tolerance of 511 keV is replaced by the
    /// canonical `Emission::annihilation()` value, matching the Python's
    /// `if isclose(energy, 511): return AnnihilationEmission`.
    pub fn match_energy_to_nuclide(&self, energy: f64) -> Option<Emission> {
        self.match_energy_with(energy, MatchOptions::default())
    }
    pub fn match_energy_with(&self, energy: f64, opts: MatchOptions) -> Option<Emission> {
        let candidates = self.collect_matching_emissions(energy, &opts);

        // Score each candidate by energy distance (weighted by emission
        // intensity when requested so exact energy matches stay at minimum
        // distance while stronger lines win close tie-breaks).
        let scored: Vec<(usize, f64)> = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match_score(e, energy, opts.weight_by_intensity).map(|s| (i, s)))
            .collect();

        let (best_idx, _) = scored
            .iter()
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .copied()?;

        let closest = candidates[best_idx].clone();

        let e_val = closest
            .energy_kev
            .as_ref()
            .map(|q| q.value.mean())
            .unwrap_or(f64::NAN);
        if (e_val - 511.0).abs() <= 1e-5f64.mul_add(511.0, 1e-8) {
            return Some(Emission::annihilation());
        }
        Some(closest)
    }
    /// Match a group of ROIs to the most common emission across their fit
    /// centroids. Callers supply the ROIs (rather than the library reaching
    /// into a `ROIManager`), which decouples this from the UI layer.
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

        // Collect non-None matches, tracking first-seen index for the
        // Counter-style tie-break.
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

        // Python: `most_common(1)` → first item on tie.
        counts
            .into_values()
            .max_by(|(_, ac, ai), (_, bc, bi)| ac.cmp(bc).then_with(|| bi.cmp(ai)))
            .map(|(e, _, _)| e)
    }
    /// Add or remove a nuclide from the visible set and emit
    /// `ViewCheckChanged`. `color` is forwarded to the event without being
    /// stored — the receiver decides how to use it.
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
    pub fn drain_events(&mut self) -> Vec<NuclideLibraryEvent> {
        self.events.drain(..).collect()
    }
    fn insert_internal(&mut self, nuclide: Nuclide) -> Result<()> {
        let id = nuclide.nuclide;
        if self.nuclides.contains_key(&id) {
            return Err(NuclideLibraryError::DuplicateNuclide(id.to_name()));
        }
        self.nuclides.insert(id, nuclide);
        Ok(())
    }
    fn collect_matching_emissions(&self, energy: f64, opts: &MatchOptions) -> Vec<&Emission> {
        if !opts.match_only_shown || self.selected.is_empty() {
            self.all_emissions()
                .filter(|e| is_eligible(e, energy, opts))
                .collect()
        } else {
            self.selected
                .iter()
                .filter_map(|id| self.nuclides.get(id))
                .flat_map(|n| n.emissions.iter())
                .filter(|e| is_eligible(e, energy, opts))
                .collect()
        }
    }
}

// ---------------------------------------------------------------------------
// Matching helpers
// ---------------------------------------------------------------------------

fn is_eligible(e: &Emission, energy: f64, opts: &MatchOptions) -> bool {
    if opts.photons_only
        && !matches!(
            e.r#type,
            Some(EmissionType::Gamma | EmissionType::XRay | EmissionType::Annihilation) | None
        )
    {
        return false;
    }
    let Some(e_val) = e.energy_kev.as_ref().map(|q| q.value.mean()) else {
        return false;
    };
    if (e_val - energy).abs() >= opts.window {
        return false;
    }
    // Python's `Emission` treats missing intensity as 0.0 by dataclass default.
    let intensity = e
        .intensity_percent
        .as_ref()
        .map(|q| q.value.mean())
        .unwrap_or(0.0);
    intensity > opts.filter_by_intensity_percent
}

/// Lower is better: pure energy distance when `weight_by_intensity` is false,
/// or `(distance + 0.5 keV) / (intensity / 100)^0.35` when true so exact
/// energy matches are never displaced by distant stronger lines, while higher
/// branching ratios still win close tie-breaks.
fn match_score(e: &Emission, target_energy: f64, weight_by_intensity: bool) -> Option<f64> {
    let e_val = e.energy_kev.as_ref()?.value.mean();
    let dist = (e_val - target_energy).abs();
    if !weight_by_intensity {
        return Some(dist);
    }
    let intensity = e.intensity_percent.as_ref()?.value.mean();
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
    use luracs_domain::{kev, percent};
    use luracs_numerics::Fit;
    use luracs_numerics::Quantity;

    #[test]
    fn test_nuclide_library_load_query_chains_and_matching() {
        let lib = NuclideLibrary::load_from_dir(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )))
        .unwrap();
        let cs = lib.get_nuclide_by_name("Cs-137").unwrap().clone();
        assert!(lib.get_nuclide(cs.nuclide).is_some());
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

        // Energy matching (all + selected)
        let m662 = lib.match_energy_to_nuclide(661.66).unwrap();
        assert_eq!(m662.parent_nuclide, Some(cs.nuclide));
        assert!(lib.match_energy_to_nuclide(999999.0).is_none());

        // 511 keV annihilation special case
        let mut custom = NuclideLibrary::empty();
        custom.add_nuclide(cs.clone()).unwrap();
        assert!(matches!(
            custom.add_nuclide(cs.clone()),
            Err(NuclideLibraryError::DuplicateNuclide(_))
        ));

        let mut ann_nuclide = cs.clone();
        ann_nuclide.nuclide = NuclideId::from_name("Na-22").unwrap();
        ann_nuclide.emissions.push(Emission {
            parent_nuclide: Some(ann_nuclide.nuclide),
            energy_kev: Some(Quantity::new(511.0, 0.0, kev())),
            intensity_percent: Some(Quantity::new(180.0, 0.0, percent())),
            r#type: None,
            origin: None,
        });
        custom.add_nuclide(ann_nuclide.clone()).unwrap();

        custom.track_selected_nuclide(ann_nuclide.nuclide, true, Color::RED);
        assert!(custom.selected().contains(&ann_nuclide.nuclide));
        let m511 = custom.match_energy_to_nuclide(511.0).unwrap();
        assert_eq!(m511.parent_nuclide, None);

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
        assert_eq!(matched.parent_nuclide, Some(cs.nuclide));

        custom.track_selected_nuclide(ann_nuclide.nuclide, false, Color::RED);
        assert!(!custom.selected().contains(&ann_nuclide.nuclide));
        assert_eq!(custom.drain_events().len(), 2);
    }

    #[test]
    fn match_energy_prefers_close_true_peak_over_distant_stronger_line() {
        let lib = NuclideLibrary::load_from_dir(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )))
        .unwrap();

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
}
