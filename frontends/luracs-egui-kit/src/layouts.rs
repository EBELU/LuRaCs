//! Dockable workspace presets and atomic `layouts.json` persistence.

mod arc_workspace {
    use std::sync::Arc;

    use craft_behavior::dock::Workspace;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn deserialize<'de, T, D>(deserializer: D) -> Result<Arc<Workspace<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Workspace::<T>::deserialize(deserializer).map(Arc::new)
    }

    pub(super) fn serialize<T, S>(
        value: &Arc<Workspace<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        value.as_ref().serialize(serializer)
    }
}

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_behavior::Axis;
use craft_behavior::dock::{
    Action, Column, DockEdge, Group, Layout, Node, Permissions, SplitSize, Workspace,
};
use luracs_io::atomic_write;
use serde::{Deserialize, Serialize};

use crate::widgets::IconId;

const BUILT_IN_IDS: [&str; 6] = [
    "default",
    "analysis",
    "survey",
    "calibration",
    "measure",
    "si_mode",
];

/// Current on-disk schema version for `layouts.json` (v3 = `craft-behavior` / `craft-ui-panels` [`Workspace`]).
pub const CURRENT_SCHEMA_VERSION: u32 = 3;

const DEFAULT_PRESET_ID: &str = "default";

/// Manages built-in and user-saved [`WorkspacePreset`]s backed by `layouts.json`.
#[derive(Debug, Clone)]
pub struct LayoutStore {
    active_preset_id: String,
    fallback: WorkspacePreset,
    presets: Vec<WorkspacePreset>,
    schema_version: u32,
}

/// All 22 dockable panels in the `LuRaCs` workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PanelId {
    /// Energy calibration fitting tool panel.
    Calibration,
    /// Interactive command console panel.
    Console,
    /// Saved spectra, spectrograms, ROIs, and instrument library browser.
    DataLibrary,
    /// Spectrum deconvolution solver panel.
    Deconvolution,
    /// Connected detectors telemetry and control panel.
    Detectors,
    /// Detector efficiency curve calibration tool panel.
    Efficiency,
    /// Contextual properties and quick-actions inspector panel.
    Inspector,
    /// Nuclide emission-line matching and isotope identification tab.
    Isotopics,
    /// Geospatial GPS track and dose-rate map screen.
    Map,
    /// Guided timed-measurement screen (sole panel in SI Mode).
    Measure,
    /// Peak-feature (backscatter, escape, sum-peak) analysis panel.
    PeakFeatures,
    /// Real-time CPS and dose-rate strip-chart panel.
    RealTimeValues,
    /// Energy resolution (FWHM) calibration tool panel.
    Resolution,
    /// SNIP / Adaptive SNIP continuum baseline estimation tool panel.
    Snip,
    /// Time-series 2D spectrogram waterfall screen.
    Spectrogram,
    /// Spectrogram regions-of-interest and calculated ratio table.
    SpectrogramRois,
    /// Primary 1D gamma-spectrum plot and ROI editor.
    Spectrum,
    /// First/second derivative spectrum plot tab.
    SpectrumDerivatives,
    /// Spectrum metadata, calibration, background, and instrument editor panel.
    SpectrumEdit,
    /// Active spectrum metadata and acquisition summary.
    SpectrumInfo,
    /// Spectrum regions-of-interest table and fitting controls.
    SpectrumRois,
    /// Filterable application log viewer panel.
    SystemLog,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedLayouts {
    active_preset_id: String,
    presets: Vec<WorkspacePreset>,
    schema_version: u32,
}

/// A named dock layout preset persisted in `layouts.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacePreset {
    /// `true` for the 6 factory presets (cannot be deleted or renamed, only reset).
    pub built_in: bool,
    /// Serialized `craft-behavior` dock workspace of [`PanelId`] tabs.
    #[serde(with = "arc_workspace")]
    pub dock_state: Arc<Workspace<PanelId>>,
    /// Stable slug identifier (`"analysis"`, `"si_mode"`, or generated user slug).
    pub id: String,
    /// `true` when docking mutations are locked (SI Mode).
    pub locked: bool,
    /// Human-readable preset name shown in the workspace switcher.
    pub name: String,
}

impl LayoutStore {
    /// Returns a reference to the currently active preset.
    #[must_use]
    pub fn active_preset(&self) -> &WorkspacePreset {
        let idx = self.active_preset_index();
        self.presets.get(idx).unwrap_or(&self.fallback)
    }

    /// Returns the active preset ID.
    #[must_use]
    pub fn active_preset_id(&self) -> &str {
        &self.active_preset_id
    }

    fn active_preset_index(&self) -> usize {
        self.presets
            .iter()
            .position(|preset| preset.id == self.active_preset_id)
            .unwrap_or(0)
    }

    /// Returns a mutable reference to the currently active preset.
    pub fn active_preset_mut(&mut self) -> &mut WorkspacePreset {
        let idx = self.active_preset_index();
        self.presets.get_mut(idx).unwrap_or(&mut self.fallback)
    }

    /// Builds the 6 factory built-in presets.
    #[must_use]
    pub fn built_in_presets() -> Vec<WorkspacePreset> {
        vec![
            build_default_preset(),
            build_analysis_preset(),
            build_survey_preset(),
            build_calibration_preset(),
            build_measure_preset(),
            build_si_mode_preset(),
        ]
    }

    /// Deletes a user-created preset. Built-in presets cannot be deleted.
    pub fn delete_user_preset(&mut self, id: &str) -> bool {
        let Some(pos) = self
            .presets
            .iter()
            .position(|preset| preset.id == id && !preset.built_in)
        else {
            return false;
        };
        self.presets.remove(pos);
        if self.active_preset_id == id {
            self.active_preset_id = self
                .presets
                .iter()
                .find(|preset| preset.id == DEFAULT_PRESET_ID)
                .or_else(|| self.presets.first())
                .map_or_else(|| DEFAULT_PRESET_ID.to_owned(), |preset| preset.id.clone());
        }
        true
    }

    /// Derives the `layouts.json` sibling path from `settings.paths.persistence_file`.
    #[must_use]
    pub fn layouts_path_from_persistence(persistence_file: &Path) -> PathBuf {
        match persistence_file.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join("layouts.json"),
            _ => PathBuf::from("layouts.json"),
        }
    }

    /// Loads presets from `path`, falling back to built-in defaults on missing,
    /// corrupt, or schema-mismatched files without modifying `path`.
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        let Some(persisted) = read_persisted_layouts(path) else {
            return Self::default();
        };

        let mut store = Self {
            active_preset_id: persisted.active_preset_id,
            fallback: build_default_preset(),
            presets: persisted.presets,
            schema_version: CURRENT_SCHEMA_VERSION,
        };
        store.normalize_loaded(path);
        store
    }

    /// Strictly loads presets from `path`, failing on I/O, parse, or schema errors.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error message if `path` cannot be read, contains
    /// invalid JSON, or specifies a `schema_version` other than [`CURRENT_SCHEMA_VERSION`].
    pub fn load_strict(path: &Path) -> Result<Self, String> {
        let contents = std::fs::read_to_string(path)
            .map_err(|err| format!("Failed to read {}: {err}", path.display()))?;
        let persisted: PersistedLayouts = serde_json::from_str(&contents)
            .map_err(|err| format!("Invalid layouts JSON in {}: {err}", path.display()))?;
        if persisted.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported layouts schema_version {} (expected {CURRENT_SCHEMA_VERSION})",
                persisted.schema_version
            ));
        }
        let mut store = Self {
            active_preset_id: persisted.active_preset_id,
            fallback: build_default_preset(),
            presets: persisted.presets,
            schema_version: CURRENT_SCHEMA_VERSION,
        };
        store.normalize_loaded(path);
        Ok(store)
    }

    /// Returns `true` if any preset (built-in or user) already has `name` (trimmed,
    /// case-insensitive), optionally ignoring `exclude_id`.
    #[must_use]
    pub fn name_exists_case_insensitive(&self, name: &str, exclude_id: Option<&str>) -> bool {
        preset_name_exists_case_insensitive(&self.presets, name, exclude_id)
    }

    fn normalize_loaded(&mut self, path: &Path) {
        // INVARIANT: Deduplicate preset IDs, enforce that `si_mode` is always
        // locked with its factory `Measure`-only tree, ensure all 6 built-ins
        // exist, and fall back to `"default"` if `active_preset_id` is missing.
        let mut seen = HashSet::new();
        self.presets.retain(|preset| seen.insert(preset.id.clone()));
        self.reconcile_built_ins(path);

        for preset in &mut self.presets {
            if !BUILT_IN_IDS.contains(&preset.id.as_str()) {
                preset.built_in = false;
            }
            if preset.dock_state.validate().is_err() {
                preset.dock_state = build_analysis_preset().dock_state;
            }
        }

        if !self
            .presets
            .iter()
            .any(|preset| preset.id == self.active_preset_id)
        {
            tracing::warn!(
                path = %path.display(),
                active_preset_id = %self.active_preset_id,
                "Active preset ID missing from layouts.json; falling back to default"
            );
            DEFAULT_PRESET_ID.clone_into(&mut self.active_preset_id);
        }
    }

    /// Looks up a preset by ID.
    #[must_use]
    pub fn preset(&self, id: &str) -> Option<&WorkspacePreset> {
        self.presets.iter().find(|preset| preset.id == id)
    }

    /// Returns all presets in display order.
    #[must_use]
    pub fn presets(&self) -> &[WorkspacePreset] {
        &self.presets
    }

    fn reconcile_built_ins(&mut self, path: &Path) {
        for factory in Self::built_in_presets() {
            let Some(existing) = self
                .presets
                .iter_mut()
                .find(|preset| preset.id == factory.id)
            else {
                self.presets.push(factory);
                continue;
            };
            existing.built_in = true;
            if factory.id == "si_mode" {
                existing.locked = true;
                existing.dock_state = factory.dock_state;
            } else {
                existing.locked = false;
                if existing.dock_state.validate().is_err() {
                    existing.dock_state = factory.dock_state;
                } else if upgrade_inspector_leaf_to_dock_column(&mut existing.dock_state) {
                    tracing::info!(
                        path = %path.display(),
                        preset = %existing.id,
                        "Upgraded right-hand Inspector tab leaf to collapsible dock column"
                    );
                }
            }
        }
    }

    /// Renames a user-created preset. Returns `false` for built-ins, missing IDs, empty names,
    /// or names that duplicate another preset (case-insensitive; case-only rename of the same
    /// preset is allowed).
    pub fn rename_user_preset(&mut self, id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() || self.name_exists_case_insensitive(trimmed, Some(id)) {
            return false;
        }
        let Some(preset) = self
            .presets
            .iter_mut()
            .find(|preset| preset.id == id && !preset.built_in)
        else {
            return false;
        };
        trimmed.clone_into(&mut preset.name);
        true
    }

    /// Restores all 6 built-in presets to their factory layouts while keeping user presets.
    pub fn reset_all_built_ins(&mut self) {
        let user_presets: Vec<WorkspacePreset> = self
            .presets
            .drain(..)
            .filter(|preset| !preset.built_in && !BUILT_IN_IDS.contains(&preset.id.as_str()))
            .collect();
        self.presets = Self::built_in_presets();
        self.presets.extend(user_presets);
        if !self
            .presets
            .iter()
            .any(|preset| preset.id == self.active_preset_id)
        {
            DEFAULT_PRESET_ID.clone_into(&mut self.active_preset_id);
        }
    }

    /// Restores a single built-in preset to its factory layout.
    pub fn reset_built_in(&mut self, id: &str) -> bool {
        let Some(factory) = Self::built_in_presets()
            .into_iter()
            .find(|preset| preset.id == id)
        else {
            return false;
        };
        if let Some(existing) = self.presets.iter_mut().find(|preset| preset.id == id) {
            *existing = factory;
        } else {
            self.presets.push(factory);
        }
        true
    }

    /// Persists the store atomically via [`luracs_io::atomic_write`].
    ///
    /// # Errors
    ///
    /// Returns an [`std::io::Error`] if JSON serialization fails or the atomic
    /// file write to `path` fails.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let payload = PersistedLayouts {
            active_preset_id: self.active_preset_id.clone(),
            presets: self.presets.clone(),
            schema_version: self.schema_version,
        };
        let json = serde_json::to_string_pretty(&payload).map_err(std::io::Error::other)?;
        atomic_write(path, json.as_bytes())
    }

    /// Clones the active preset's dock tree into a new unlocked user preset,
    /// selects it as active, and returns its generated ID.
    pub fn save_current_as(&mut self, name: &str) -> String {
        let trimmed = name.trim();
        let display_name = if trimmed.is_empty() {
            "Custom Layout".to_owned()
        } else {
            trimmed.to_owned()
        };
        let id = self.unique_user_id(&display_name);
        let dock_state = Arc::new(self.active_preset().dock_state.as_ref().clone());
        self.presets.push(WorkspacePreset {
            built_in: false,
            dock_state,
            id: id.clone(),
            locked: false,
            name: display_name,
        });
        self.active_preset_id.clone_from(&id);
        id
    }

    /// Switches the active preset to `id`, returning `false` if `id` does not exist.
    pub fn select_preset(&mut self, id: &str) -> bool {
        if self.presets.iter().any(|preset| preset.id == id) {
            id.clone_into(&mut self.active_preset_id);
            true
        } else {
            false
        }
    }

    fn unique_user_id(&self, name: &str) -> String {
        let base = slugify(name);
        let mut candidate = base.clone();
        let mut suffix = 2_usize;
        while self.presets.iter().any(|preset| preset.id == candidate) {
            candidate = format!("{base}-{suffix}");
            suffix = suffix.saturating_add(1);
        }
        candidate
    }
}

impl Default for LayoutStore {
    fn default() -> Self {
        Self {
            active_preset_id: DEFAULT_PRESET_ID.to_owned(),
            fallback: build_default_preset(),
            presets: Self::built_in_presets(),
            schema_version: CURRENT_SCHEMA_VERSION,
        }
    }
}

impl PanelId {
    /// Ordered list of every [`PanelId`] variant.
    pub const ALL: [Self; 22] = [
        Self::Spectrum,
        Self::Spectrogram,
        Self::Map,
        Self::Measure,
        Self::Isotopics,
        Self::SpectrumDerivatives,
        Self::SpectrumRois,
        Self::SpectrogramRois,
        Self::SpectrumInfo,
        Self::DataLibrary,
        Self::Calibration,
        Self::Resolution,
        Self::Efficiency,
        Self::Deconvolution,
        Self::PeakFeatures,
        Self::Snip,
        Self::SpectrumEdit,
        Self::RealTimeValues,
        Self::Detectors,
        Self::Console,
        Self::SystemLog,
        Self::Inspector,
    ];

    /// Whether this panel may be closed by the user in unlocked presets.
    #[must_use]
    pub const fn closable(self) -> bool {
        true
    }

    /// Crisp Craft vector icon representing this panel in tab strips and menus.
    #[must_use]
    pub const fn icon(self) -> IconId {
        match self {
            Self::Spectrum => IconId::LineChart,
            Self::Spectrogram => IconId::Grid,
            Self::Map => IconId::Map,
            Self::Measure => IconId::Measure,
            Self::Isotopics => IconId::Atom,
            Self::SpectrumDerivatives | Self::Snip => IconId::Waveform,
            Self::SpectrumRois | Self::SpectrogramRois => IconId::RangeBrackets,
            Self::SpectrumInfo => IconId::Info,
            Self::DataLibrary => IconId::Library,
            Self::Calibration => IconId::Ruler,
            Self::Resolution => IconId::BellCurve,
            Self::Efficiency => IconId::Curve,
            Self::Deconvolution => IconId::Waves,
            Self::PeakFeatures => IconId::PeakMarker,
            Self::SpectrumEdit | Self::Inspector => IconId::Inspector,
            Self::RealTimeValues => IconId::Pulse,
            Self::Detectors => IconId::Crosshair,
            Self::Console => IconId::Console,
            Self::SystemLog => IconId::Log,
        }
    }

    /// Human-readable tab title shown in the dock tab bar and menus.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Spectrum => "Spectrum",
            Self::Spectrogram => "Spectrogram",
            Self::Map => "Map",
            Self::Measure => "Measure",
            Self::Isotopics => "Isotopics",
            Self::SpectrumDerivatives => "Spectrum Derivatives",
            Self::SpectrumRois => "Spectrum ROIs",
            Self::SpectrogramRois => "Spectrogram ROIs",
            Self::SpectrumInfo => "Spectrum Info",
            Self::DataLibrary => "Data Library",
            Self::Calibration => "Calibration",
            Self::Resolution => "Resolution",
            Self::Efficiency => "Efficiency",
            Self::Deconvolution => "Deconvolution",
            Self::PeakFeatures => "Peak Features",
            Self::Snip => "SNIP",
            Self::SpectrumEdit => "Spectrum Edit",
            Self::RealTimeValues => "Real Time Values",
            Self::Detectors => "Detectors",
            Self::Console => "Console",
            Self::SystemLog => "System Log",
            Self::Inspector => "Inspector",
        }
    }
}

fn build_analysis_preset() -> WorkspacePreset {
    let left_col = Node::split(
        Axis::Y,
        SplitSize::Ratio(0.62),
        Node::tabs(vec![PanelId::Spectrum], 0),
        Node::tabs(
            vec![
                PanelId::SpectrumRois,
                PanelId::SpectrumInfo,
                PanelId::Isotopics,
                PanelId::Console,
                PanelId::SystemLog,
            ],
            0,
        ),
    );
    let inspector_dock = Node::dock(
        DockEdge::End,
        vec![Column::new(vec![Group::new(vec![PanelId::Inspector], 0)]).with_width(320.0)],
    );
    let root = Node::split(
        Axis::X,
        SplitSize::FixedSecond(320.0),
        left_col,
        inspector_dock,
    );
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "analysis".to_owned(),
        locked: false,
        name: "Analysis".to_owned(),
    }
}

fn build_calibration_preset() -> WorkspacePreset {
    let left_col = Node::split(
        Axis::Y,
        SplitSize::Ratio(0.65),
        Node::tabs(vec![PanelId::Spectrum], 0),
        Node::tabs(
            vec![
                PanelId::DataLibrary,
                PanelId::SpectrumInfo,
                PanelId::SpectrumRois,
            ],
            0,
        ),
    );
    let right_col = Node::tabs(
        vec![
            PanelId::Calibration,
            PanelId::Resolution,
            PanelId::Efficiency,
            PanelId::Deconvolution,
            PanelId::PeakFeatures,
            PanelId::Snip,
        ],
        0,
    );
    let root = Node::split(Axis::X, SplitSize::Ratio(0.55), left_col, right_col);
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "calibration".to_owned(),
        locked: false,
        name: "Calibration & QA".to_owned(),
    }
}

fn build_default_preset() -> WorkspacePreset {
    let left_col = Node::split(
        Axis::Y,
        SplitSize::Ratio(0.62),
        Node::tabs(
            vec![
                PanelId::Spectrum,
                PanelId::Spectrogram,
                PanelId::Map,
                PanelId::Measure,
            ],
            0,
        ),
        Node::tabs(
            vec![
                PanelId::SpectrumInfo,
                PanelId::SpectrumRois,
                PanelId::SpectrogramRois,
                PanelId::Isotopics,
                PanelId::Console,
                PanelId::SystemLog,
            ],
            0,
        ),
    );
    let inspector_dock = Node::dock(
        DockEdge::End,
        vec![Column::new(vec![Group::new(vec![PanelId::Inspector], 0)]).with_width(320.0)],
    );
    let root = Node::split(
        Axis::X,
        SplitSize::FixedSecond(320.0),
        left_col,
        inspector_dock,
    );
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "default".to_owned(),
        locked: false,
        name: "Default".to_owned(),
    }
}

fn build_measure_preset() -> WorkspacePreset {
    let root = Node::split(
        Axis::Y,
        SplitSize::Ratio(0.72),
        Node::tabs(vec![PanelId::Measure], 0),
        Node::tabs(
            vec![
                PanelId::Detectors,
                PanelId::RealTimeValues,
                PanelId::SpectrumInfo,
            ],
            0,
        ),
    );
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "measure".to_owned(),
        locked: false,
        name: "Measure".to_owned(),
    }
}

fn build_si_mode_preset() -> WorkspacePreset {
    let root = Node::tabs(vec![PanelId::Measure], 0);
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "si_mode".to_owned(),
        locked: true,
        name: "SI Mode".to_owned(),
    }
}

fn build_survey_preset() -> WorkspacePreset {
    let top_row = Node::split(
        Axis::X,
        SplitSize::Ratio(0.52),
        Node::tabs(vec![PanelId::Map], 0),
        Node::tabs(vec![PanelId::Spectrogram], 0),
    );
    let root = Node::split(
        Axis::Y,
        SplitSize::Ratio(0.64),
        top_row,
        Node::tabs(
            vec![
                PanelId::SpectrogramRois,
                PanelId::RealTimeValues,
                PanelId::Detectors,
                PanelId::SystemLog,
            ],
            0,
        ),
    );
    WorkspacePreset {
        built_in: true,
        dock_state: Arc::new(Workspace::new(Layout::new(Some(root), Vec::new()))),
        id: "survey".to_owned(),
        locked: false,
        name: "Survey".to_owned(),
    }
}

fn node_group_anchor_with_any(node: &Node<PanelId>, candidates: &[PanelId]) -> Option<PanelId> {
    match node {
        Node::Tabs { panels, .. } => {
            if panels.iter().any(|panel| candidates.contains(panel)) {
                panels.first().copied()
            } else {
                None
            }
        }
        Node::Split { first, second, .. } => node_group_anchor_with_any(first, candidates)
            .or_else(|| node_group_anchor_with_any(second, candidates)),
        Node::Stack { entries, .. } => entries
            .iter()
            .find(|entry| candidates.contains(&entry.panel))
            .map(|entry| entry.panel),
        Node::Dock { columns, .. } => columns.iter().find_map(|col| {
            col.groups.iter().find_map(|group| {
                if group.panels.iter().any(|panel| candidates.contains(panel)) {
                    group.panels.first().copied()
                } else {
                    None
                }
            })
        }),
        _ => None,
    }
}

fn node_is_panel_active(node: &Node<PanelId>, panel: PanelId) -> bool {
    match node {
        Node::Tabs { panels, active, .. } => panels.get(*active) == Some(&panel),
        Node::Split { first, second, .. } => {
            node_is_panel_active(first, panel) || node_is_panel_active(second, panel)
        }
        Node::Stack { entries, .. } => entries
            .iter()
            .any(|entry| entry.open && entry.panel == panel),
        Node::Dock { columns, .. } => columns.iter().any(|col| {
            col.groups
                .iter()
                .any(|group| group.panels.get(group.active) == Some(&panel))
        }),
        _ => false,
    }
}

/// Returns `true` if any preset in `presets` (built-in or user) already has `name`
/// (trimmed, case-insensitive), optionally ignoring the preset with `exclude_id`.
#[must_use]
pub fn preset_name_exists_case_insensitive(
    presets: &[WorkspacePreset],
    name: &str,
    exclude_id: Option<&str>,
) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    presets.iter().any(|preset| {
        exclude_id.is_none_or(|excluded| preset.id != excluded)
            && preset.name.trim().eq_ignore_ascii_case(trimmed)
    })
}

fn read_persisted_layouts(path: &Path) -> Option<PersistedLayouts> {
    if !path.exists() {
        return None;
    }
    let contents = std::fs::read_to_string(path)
        .inspect_err(|err| {
            tracing::warn!(
                path = %path.display(),
                %err,
                "Failed to read layouts.json; falling back to built-in defaults"
            );
        })
        .ok()?;
    let persisted: PersistedLayouts = serde_json::from_str(&contents)
        .inspect_err(|err| {
            tracing::warn!(
                path = %path.display(),
                %err,
                "Failed to parse layouts.json; falling back to built-in defaults"
            );
        })
        .ok()?;
    if persisted.schema_version != CURRENT_SCHEMA_VERSION {
        tracing::warn!(
            path = %path.display(),
            found = persisted.schema_version,
            expected = CURRENT_SCHEMA_VERSION,
            "Unsupported layouts.json schema_version; falling back to built-in defaults"
        );
        return None;
    }
    Some(persisted)
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "custom".to_owned()
    } else {
        out
    }
}

/// Upgrades a legacy v3 root `Axis::X` split whose right child is a bare single-tab
/// `Node::Tabs { panels: [PanelId::Inspector], .. }` into a collapsible `DockEdge::End`
/// [`Node::Dock`] column so existing `layouts.json` files gain the collapse chevron.
fn upgrade_inspector_leaf_to_dock_column(workspace: &mut Arc<Workspace<PanelId>>) -> bool {
    let layout = workspace.layout();
    let Some(Node::Split {
        axis: Axis::X,
        first,
        second,
        ..
    }) = layout.root.as_ref()
    else {
        return false;
    };
    let Node::Tabs { panels, .. } = second.as_ref() else {
        return false;
    };
    if panels.as_slice() != [PanelId::Inspector] {
        return false;
    }
    let upgraded = build_inspector_dock_upgrade(first.as_ref(), layout);
    if upgraded.validate().is_err() {
        return false;
    }
    *workspace = Arc::new(upgraded);
    true
}

fn build_inspector_dock_upgrade(
    first: &Node<PanelId>,
    layout: &Layout<PanelId>,
) -> Workspace<PanelId> {
    let inspector_dock = Node::dock(
        DockEdge::End,
        vec![Column::new(vec![Group::new(vec![PanelId::Inspector], 0)]).with_width(320.0)],
    );
    let new_root = Node::split(
        Axis::X,
        SplitSize::FixedSecond(320.0),
        first.clone(),
        inspector_dock,
    );
    Workspace::new(Layout::new(Some(new_root), layout.floating.clone()))
}

/// Returns the group anchor panel of the first tab group in `workspace` containing any candidate.
#[must_use]
pub fn workspace_find_anchor(
    workspace: &Workspace<PanelId>,
    candidates: &[PanelId],
) -> Option<PanelId> {
    let layout = workspace.layout();
    if let Some(root) = layout.root.as_ref()
        && let Some(anchor) = node_group_anchor_with_any(root, candidates)
    {
        return Some(anchor);
    }
    layout.floating.iter().find_map(|win| {
        win.column.groups.iter().find_map(|group| {
            if group.panels.iter().any(|panel| candidates.contains(panel)) {
                group.panels.first().copied()
            } else {
                None
            }
        })
    })
}

/// Focuses `panel` if already open, or opens it beside `preferred_anchor` (or the first active panel).
pub fn workspace_focus_or_open(
    workspace: &mut Arc<Workspace<PanelId>>,
    panel: PanelId,
    preferred_anchor: Option<PanelId>,
) -> bool {
    if workspace.layout().contains(&panel) {
        return Arc::make_mut(workspace)
            .apply(Action::reveal(panel), false, |_| Permissions::ALL)
            .is_ok();
    }
    let anchor = preferred_anchor
        .filter(|candidate| workspace.layout().contains(candidate))
        .or_else(|| {
            workspace
                .layout()
                .root
                .as_ref()
                .and_then(craft_behavior::dock::first_active)
                .copied()
        });
    Arc::make_mut(workspace)
        .apply(Action::open(panel, anchor), false, |_| Permissions::ALL)
        .is_ok()
}

/// Returns `true` if `panel` is currently the active tab of its group in `workspace`.
#[must_use]
pub fn workspace_is_panel_active(workspace: &Workspace<PanelId>, panel: PanelId) -> bool {
    let layout = workspace.layout();
    if layout
        .root
        .as_ref()
        .is_some_and(|root| node_is_panel_active(root, panel))
    {
        return true;
    }
    layout.floating.iter().any(|win| {
        win.column
            .groups
            .iter()
            .any(|group| group.panels.get(group.active) == Some(&panel))
    })
}

/// Returns `true` if `panel` is open anywhere in `workspace`.
#[must_use]
pub fn workspace_is_panel_open(workspace: &Workspace<PanelId>, panel: PanelId) -> bool {
    workspace.layout().contains(&panel)
}

/// Returns all open panels currently placed in `workspace` (docked tree plus floating windows).
#[must_use]
pub fn workspace_panels(workspace: &Workspace<PanelId>) -> Vec<PanelId> {
    workspace.layout().panels().into_iter().copied().collect()
}

/// Removes `panel` from `workspace`, returning `true` if it was present and closed.
pub fn workspace_remove_panel(workspace: &mut Arc<Workspace<PanelId>>, panel: PanelId) -> bool {
    if !workspace.layout().contains(&panel) {
        return false;
    }
    Arc::make_mut(workspace)
        .apply(Action::close(panel), false, |_| Permissions::ALL)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "luracs_workbench_layouts_{label}_{}",
                std::process::id()
            ));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp test directory");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn built_in_presets_contain_expected_panels_and_si_mode_uses_measure() {
        assert_eq!(PanelId::ALL.len(), 22);
        let all_unique: HashSet<PanelId> = PanelId::ALL.iter().copied().collect();
        assert_eq!(all_unique.len(), 22);
        for panel in PanelId::ALL {
            assert_ne!(panel.title(), "");
            assert!(panel.closable());
        }

        let store = LayoutStore::default();
        let expected_ids = [
            "default",
            "analysis",
            "survey",
            "calibration",
            "measure",
            "si_mode",
        ];
        assert_eq!(store.presets().len(), expected_ids.len());
        for expected_id in expected_ids {
            let preset = store.preset(expected_id).expect("missing built-in preset");
            assert!(preset.built_in);
            let panels = collect_panels(preset);
            assert!(!panels.is_empty(), "preset {expected_id} should have tabs");
            let unique: HashSet<PanelId> = panels.iter().copied().collect();
            assert_eq!(
                unique.len(),
                panels.len(),
                "preset {expected_id} has duplicate panels: {panels:?}"
            );
        }

        let si = store.preset("si_mode").expect("si_mode exists");
        assert!(si.locked);
        assert!(si.built_in);
        assert_eq!(collect_panels(si), vec![PanelId::Measure]);
    }

    fn collect_panels(preset: &WorkspacePreset) -> Vec<PanelId> {
        workspace_panels(&preset.dock_state)
    }

    #[test]
    fn duplicate_name_check_is_case_insensitive_and_allows_self_case_rename() {
        let mut store = LayoutStore::default();
        let id_a = store.save_current_as("Field Run");
        let id_b = store.save_current_as("Night Shift");

        assert!(store.name_exists_case_insensitive("analysis", None));
        assert!(store.name_exists_case_insensitive("  FIELD RUN  ", None));
        assert!(!store.name_exists_case_insensitive("field run", Some(&id_a)));
        assert!(store.name_exists_case_insensitive("field run", Some(&id_b)));
        assert!(!store.name_exists_case_insensitive("Brand New", None));

        // Duplicate against built-in or sibling user preset is rejected.
        assert!(!store.rename_user_preset(&id_a, "Survey"));
        assert!(!store.rename_user_preset(&id_a, "night shift"));
        // Case-only rename of the same preset is allowed.
        assert!(store.rename_user_preset(&id_a, "FIELD RUN"));
        assert_eq!(
            store.preset(&id_a).map(|preset| preset.name.as_str()),
            Some("FIELD RUN")
        );
    }

    #[test]
    fn layout_store_handles_corrupt_json_unknown_panel_and_schema_mismatch() {
        let dir = TempDirGuard::new("corrupt");

        // 1. Corrupt JSON
        let corrupt_path = dir.path().join("corrupt.json");
        let corrupt_raw = "{not valid json!!!";
        std::fs::write(&corrupt_path, corrupt_raw).expect("write corrupt json");
        let corrupt_store = LayoutStore::load_or_default(&corrupt_path);
        assert_eq!(corrupt_store.active_preset().id, "default");
        assert_eq!(corrupt_store.presets().len(), 6);
        assert_eq!(
            std::fs::read_to_string(&corrupt_path).expect("read back corrupt file"),
            corrupt_raw,
            "load_or_default must not clobber corrupt file"
        );

        // 2. Unknown PanelId
        let mut valid_store = LayoutStore::default();
        assert!(valid_store.select_preset("survey"));
        let valid_path = dir.path().join("unknown_panel.json");
        valid_store.save(&valid_path).expect("save baseline");
        assert_eq!(
            LayoutStore::load_or_default(&valid_path).active_preset().id,
            "survey",
            "unmodified baseline must round-trip as survey"
        );
        let json = std::fs::read_to_string(&valid_path).expect("read baseline");
        let patched_unknown = json.replacen("\"Spectrum\"", "\"NonExistentPanel\"", 1);
        assert_ne!(json, patched_unknown);
        std::fs::write(&valid_path, &patched_unknown).expect("write unknown panel json");
        let unknown_store = LayoutStore::load_or_default(&valid_path);
        assert_eq!(unknown_store.active_preset().id, "default");
        assert_eq!(unknown_store.presets().len(), 6);

        // 3. Future schema_version
        let schema_path = dir.path().join("future_schema.json");
        let future_version = CURRENT_SCHEMA_VERSION + 99;
        let patched_schema = json.replacen(
            &format!("\"schema_version\": {CURRENT_SCHEMA_VERSION}"),
            &format!("\"schema_version\": {future_version}"),
            1,
        );
        assert_ne!(json, patched_schema);
        std::fs::write(&schema_path, patched_schema).expect("write future schema json");
        let future_store = LayoutStore::load_or_default(&schema_path);
        assert_eq!(future_store.active_preset().id, "default");
        assert_eq!(future_store.presets().len(), 6);
    }

    #[test]
    fn layout_store_round_trip_json_and_user_presets() {
        let dir = TempDirGuard::new("round_trip");
        let persistence = dir.path().join("app.ron");
        let layouts_path = LayoutStore::layouts_path_from_persistence(&persistence);
        assert_eq!(layouts_path, dir.path().join("layouts.json"));

        let mut store = LayoutStore::load_or_default(&layouts_path);
        assert_eq!(store.active_preset().id, "default");

        let custom_id = store.save_current_as("Dual Lab");
        assert_eq!(store.active_preset().id, custom_id);
        let expected_tabs = collect_panels(store.active_preset());
        assert!(!store.active_preset().built_in);
        assert!(!store.active_preset().locked);

        store.save(&layouts_path).expect("save layouts.json");
        assert!(layouts_path.exists());
        let leftover_tmps: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read temp dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                name_str.starts_with(".layouts.json") && name_str.ends_with(".tmp")
            })
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "temp files must be renamed away, found: {leftover_tmps:?}"
        );

        let mut reloaded = LayoutStore::load_or_default(&layouts_path);
        assert_eq!(reloaded.active_preset().id, custom_id);
        assert_eq!(reloaded.active_preset().name, "Dual Lab");
        assert_eq!(collect_panels(reloaded.active_preset()), expected_tabs);

        assert!(reloaded.rename_user_preset(&custom_id, "Dual Lab Renamed"));
        assert_eq!(reloaded.active_preset().name, "Dual Lab Renamed");
        assert!(reloaded.delete_user_preset(&custom_id));
        assert_eq!(reloaded.active_preset().id, "default");
    }

    #[test]
    fn load_strict_reports_missing_malformed_and_schema_mismatch_errors() {
        let dir = TempDirGuard::new("load_strict");

        // 1. Missing file
        let missing = dir.path().join("does_not_exist.json");
        let missing_err = LayoutStore::load_strict(&missing).expect_err("missing file must error");
        assert!(
            missing_err.contains("Failed to read"),
            "unexpected error: {missing_err}"
        );

        // 2. Malformed JSON
        let malformed = dir.path().join("malformed.json");
        std::fs::write(&malformed, "{ not valid json").expect("write malformed");
        let malformed_err =
            LayoutStore::load_strict(&malformed).expect_err("malformed json must error");
        assert!(
            malformed_err.contains("Invalid layouts JSON"),
            "unexpected error: {malformed_err}"
        );

        // 3. Unsupported schema_version
        let valid_path = dir.path().join("valid.json");
        let mut store = LayoutStore::default();
        let user_id = store.save_current_as("Strict Test");
        store.save(&valid_path).expect("save valid store");
        let json = std::fs::read_to_string(&valid_path).expect("read valid json");

        let future_path = dir.path().join("future.json");
        let future_version = CURRENT_SCHEMA_VERSION + 7;
        let patched = json.replacen(
            &format!("\"schema_version\": {CURRENT_SCHEMA_VERSION}"),
            &format!("\"schema_version\": {future_version}"),
            1,
        );
        std::fs::write(&future_path, patched).expect("write future schema");
        let schema_err =
            LayoutStore::load_strict(&future_path).expect_err("schema mismatch must error");
        assert!(
            schema_err.contains("Unsupported layouts schema_version"),
            "unexpected error: {schema_err}"
        );

        // 4. Valid file loads cleanly and preserves user presets
        let loaded = LayoutStore::load_strict(&valid_path).expect("valid file must load");
        assert!(loaded.preset(&user_id).is_some());

        // 5. Legacy v1 egui_dock file falls back cleanly in load_or_default without clobbering
        let legacy_path = dir.path().join("legacy_v1.json");
        let legacy_raw = r#"{"schema_version":1,"active_preset_id":"analysis","presets":[]}"#;
        std::fs::write(&legacy_path, legacy_raw).expect("write legacy v1");
        let fallback = LayoutStore::load_or_default(&legacy_path);
        assert_eq!(fallback.active_preset().id, "default");
        assert_eq!(fallback.presets().len(), 6);
        assert_eq!(
            std::fs::read_to_string(&legacy_path).expect("read back legacy v1"),
            legacy_raw
        );
    }

    #[test]
    fn loaded_invalid_workspace_falls_back_to_factory_preset() {
        let dir = TempDirGuard::new("invalid_workspace");
        let path = dir.path().join("layouts.json");

        let store = LayoutStore::default();
        store.save(&path).expect("save valid layout");

        let reloaded = LayoutStore::load_or_default(&path);
        reloaded
            .preset("analysis")
            .expect("analysis")
            .dock_state
            .validate()
            .expect("reloaded analysis preset must validate");
    }

    #[test]
    fn reset_built_in_restores_factory_dock_state_and_protects_built_ins_from_delete() {
        let mut store = LayoutStore::default();
        for id in [
            "default",
            "analysis",
            "survey",
            "calibration",
            "measure",
            "si_mode",
        ] {
            assert!(
                !store.delete_user_preset(id),
                "built-in preset {id} must not be deletable"
            );
        }

        let default_analysis_tabs = collect_panels(store.preset("analysis").expect("analysis"));
        assert!(store.select_preset("analysis"));
        store.active_preset_mut().dock_state = Arc::new(Workspace::new(Layout::new(
            Some(Node::tabs(vec![PanelId::Console], 0)),
            Vec::new(),
        )));
        assert_eq!(
            collect_panels(store.preset("analysis").expect("analysis")),
            vec![PanelId::Console]
        );

        assert!(store.reset_built_in("analysis"));
        assert_eq!(
            collect_panels(store.preset("analysis").expect("analysis")),
            default_analysis_tabs
        );
        assert!(!store.reset_built_in("does_not_exist"));

        let custom_id = store.save_current_as("Keep Me");
        assert!(store.select_preset("survey"));
        store.active_preset_mut().dock_state = Arc::new(Workspace::new(Layout::new(
            Some(Node::tabs(vec![PanelId::SystemLog], 0)),
            Vec::new(),
        )));
        store.reset_all_built_ins();
        assert!(store.preset(&custom_id).is_some());
        assert_ne!(
            collect_panels(store.preset("survey").expect("survey")),
            vec![PanelId::SystemLog]
        );
    }

    #[test]
    fn workspace_panel_helpers_inspect_focus_and_remove_panels() {
        let mut store = LayoutStore::default();
        let ws = &mut store.active_preset_mut().dock_state;
        assert!(workspace_is_panel_open(ws, PanelId::Spectrum));
        assert!(workspace_is_panel_active(ws, PanelId::Spectrum));
        let anchor = workspace_find_anchor(ws, &[PanelId::SpectrumInfo]);
        assert!(anchor.is_some());
        assert!(workspace_focus_or_open(ws, PanelId::Calibration, anchor));
        assert!(workspace_is_panel_open(ws, PanelId::Calibration));
        assert!(workspace_remove_panel(ws, PanelId::Calibration));
        assert!(!workspace_is_panel_open(ws, PanelId::Calibration));
    }
}
