//! Dockable workspace presets and atomic `layouts.json` persistence.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use eframe::egui::Rect;
use egui_dock::{DockState, Node, NodeIndex};
use serde::{Deserialize, Serialize};

/// Current on-disk schema version for `layouts.json`.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

const DEFAULT_PRESET_ID: &str = "analysis";
const BUILT_IN_IDS: [&str; 5] = ["analysis", "survey", "calibration", "measure", "si_mode"];

/// All 20 dockable panels in the LuRaCs workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PanelId {
    Spectrum,
    Spectrogram,
    Map,
    Measure,
    Isotopics,
    SpectrumDerivatives,
    SpectrumRois,
    SpectrogramRois,
    SpectrumInfo,
    DataLibrary,
    Calibration,
    Resolution,
    Efficiency,
    Deconvolution,
    PeakFeatures,
    RealTimeValues,
    Detectors,
    Console,
    SystemLog,
    Inspector,
}

impl PanelId {
    /// Ordered list of every [`PanelId`] variant.
    pub const ALL: [Self; 20] = [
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
        Self::RealTimeValues,
        Self::Detectors,
        Self::Console,
        Self::SystemLog,
        Self::Inspector,
    ];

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
            Self::RealTimeValues => "Real Time Values",
            Self::Detectors => "Detectors",
            Self::Console => "Console",
            Self::SystemLog => "System Log",
            Self::Inspector => "Inspector",
        }
    }

    /// Whether this panel may be closed by the user in unlocked presets.
    #[must_use]
    pub const fn closable(self) -> bool {
        true
    }
}

/// A named dock layout preset persisted in `layouts.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacePreset {
    pub id: String,
    pub name: String,
    pub built_in: bool,
    pub locked: bool,
    pub dock_state: DockState<PanelId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedLayouts {
    schema_version: u32,
    active_preset_id: String,
    presets: Vec<WorkspacePreset>,
}

/// Manages built-in and user-saved [`WorkspacePreset`]s backed by `layouts.json`.
#[derive(Debug, Clone)]
pub struct LayoutStore {
    schema_version: u32,
    active_preset_id: String,
    presets: Vec<WorkspacePreset>,
}

impl Default for LayoutStore {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            active_preset_id: DEFAULT_PRESET_ID.to_owned(),
            presets: Self::built_in_presets(),
        }
    }
}

impl LayoutStore {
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
        if !path.exists() {
            return Self::default();
        }

        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    %err,
                    "Failed to read layouts.json; falling back to built-in defaults"
                );
                return Self::default();
            }
        };

        let persisted: PersistedLayouts = match serde_json::from_str(&contents) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    %err,
                    "Failed to parse layouts.json; falling back to built-in defaults"
                );
                return Self::default();
            }
        };

        if persisted.schema_version != CURRENT_SCHEMA_VERSION {
            tracing::warn!(
                path = %path.display(),
                found = persisted.schema_version,
                expected = CURRENT_SCHEMA_VERSION,
                "Unsupported layouts.json schema_version; falling back to built-in defaults"
            );
            return Self::default();
        }

        let mut store = Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            active_preset_id: persisted.active_preset_id,
            presets: persisted.presets,
        };
        store.normalize_loaded(path);
        store
    }

    /// Strictly loads presets from `path`, returning an error message on I/O,
    /// JSON parse, or unsupported schema version failures.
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
            schema_version: CURRENT_SCHEMA_VERSION,
            active_preset_id: persisted.active_preset_id,
            presets: persisted.presets,
        };
        store.normalize_loaded(path);
        Ok(store)
    }

    /// Persists the store atomically by writing a sibling `.tmp` file and renaming.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }

        let mut presets = self.presets.clone();
        for preset in &mut presets {
            sanitize_dock_state_for_json(&mut preset.dock_state);
        }
        let payload = PersistedLayouts {
            schema_version: self.schema_version,
            active_preset_id: self.active_preset_id.clone(),
            presets,
        };
        let json = serde_json::to_string_pretty(&payload).map_err(std::io::Error::other)?;
        let tmp_path = temp_path_for(path);

        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();

        if write_result.is_err() {
            drop(std::fs::remove_file(&tmp_path));
        }
        write_result
    }

    /// Returns all presets in display order.
    #[must_use]
    pub fn presets(&self) -> &[WorkspacePreset] {
        &self.presets
    }

    /// Returns the active preset ID.
    #[must_use]
    pub fn active_preset_id(&self) -> &str {
        &self.active_preset_id
    }

    /// Looks up a preset by ID.
    #[must_use]
    pub fn preset(&self, id: &str) -> Option<&WorkspacePreset> {
        self.presets.iter().find(|preset| preset.id == id)
    }

    /// Returns a reference to the currently active preset.
    #[must_use]
    pub fn active_preset(&self) -> &WorkspacePreset {
        let idx = self.active_preset_index();
        &self.presets[idx]
    }

    /// Returns a mutable reference to the currently active preset.
    pub fn active_preset_mut(&mut self) -> &mut WorkspacePreset {
        let idx = self.active_preset_index();
        &mut self.presets[idx]
    }

    /// Switches the active preset to `id`, returning `false` if `id` does not exist.
    pub fn select_preset(&mut self, id: &str) -> bool {
        if self.presets.iter().any(|preset| preset.id == id) {
            self.active_preset_id = id.to_owned();
            true
        } else {
            false
        }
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
        let dock_state = self.active_preset().dock_state.clone();
        self.presets.push(WorkspacePreset {
            id: id.clone(),
            name: display_name,
            built_in: false,
            locked: false,
            dock_state,
        });
        self.active_preset_id = id.clone();
        id
    }

    /// Renames a user-created preset. Returns `false` for built-ins, missing IDs, or empty names.
    pub fn rename_user_preset(&mut self, id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(preset) = self
            .presets
            .iter_mut()
            .find(|preset| preset.id == id && !preset.built_in)
        else {
            return false;
        };
        preset.name = trimmed.to_owned();
        true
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

    /// Restores all 5 built-in presets to their factory layouts while keeping user presets.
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
            self.active_preset_id = DEFAULT_PRESET_ID.to_owned();
        }
    }

    /// Builds the 5 factory built-in presets.
    #[must_use]
    pub fn built_in_presets() -> Vec<WorkspacePreset> {
        vec![
            build_analysis_preset(),
            build_survey_preset(),
            build_calibration_preset(),
            build_measure_preset(),
            build_si_mode_preset(),
        ]
    }

    fn active_preset_index(&self) -> usize {
        self.presets
            .iter()
            .position(|preset| preset.id == self.active_preset_id)
            .unwrap_or(0)
    }

    fn unique_user_id(&self, name: &str) -> String {
        let base = slugify(name);
        let mut candidate = base.clone();
        let mut suffix = 2usize;
        while self.presets.iter().any(|preset| preset.id == candidate) {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        candidate
    }

    fn normalize_loaded(&mut self, path: &Path) {
        let mut seen = HashSet::new();
        self.presets.retain(|preset| seen.insert(preset.id.clone()));

        let factories = Self::built_in_presets();
        for factory in factories {
            if let Some(existing) = self
                .presets
                .iter_mut()
                .find(|preset| preset.id == factory.id)
            {
                existing.built_in = true;
                if factory.id == "si_mode" {
                    existing.locked = true;
                    existing.dock_state = factory.dock_state;
                } else {
                    existing.locked = false;
                }
            } else {
                self.presets.push(factory);
            }
        }

        for preset in &mut self.presets {
            if !BUILT_IN_IDS.contains(&preset.id.as_str()) {
                preset.built_in = false;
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
                "Active preset ID missing from layouts.json; falling back to analysis"
            );
            self.active_preset_id = DEFAULT_PRESET_ID.to_owned();
        }
    }
}

fn build_analysis_preset() -> WorkspacePreset {
    let mut dock_state = DockState::new(vec![PanelId::Spectrum]);
    let [main_left, _right] =
        dock_state
            .main_surface_mut()
            .split_right(NodeIndex::root(), 0.74, vec![PanelId::Inspector]);
    let [_top, _bottom] = dock_state.main_surface_mut().split_below(
        main_left,
        0.62,
        vec![
            PanelId::SpectrumRois,
            PanelId::SpectrumInfo,
            PanelId::Isotopics,
            PanelId::Console,
            PanelId::SystemLog,
        ],
    );
    WorkspacePreset {
        id: "analysis".to_owned(),
        name: "Analysis".to_owned(),
        built_in: true,
        locked: false,
        dock_state,
    }
}

fn build_survey_preset() -> WorkspacePreset {
    let mut dock_state = DockState::new(vec![PanelId::Map]);
    let [top, _bottom] = dock_state.main_surface_mut().split_below(
        NodeIndex::root(),
        0.64,
        vec![
            PanelId::SpectrogramRois,
            PanelId::RealTimeValues,
            PanelId::Detectors,
            PanelId::SystemLog,
        ],
    );
    let [_left, _right] =
        dock_state
            .main_surface_mut()
            .split_right(top, 0.52, vec![PanelId::Spectrogram]);
    WorkspacePreset {
        id: "survey".to_owned(),
        name: "Survey".to_owned(),
        built_in: true,
        locked: false,
        dock_state,
    }
}

fn build_calibration_preset() -> WorkspacePreset {
    let mut dock_state = DockState::new(vec![PanelId::Spectrum]);
    let [left, _right] = dock_state.main_surface_mut().split_right(
        NodeIndex::root(),
        0.55,
        vec![
            PanelId::Calibration,
            PanelId::Resolution,
            PanelId::Efficiency,
            PanelId::Deconvolution,
            PanelId::PeakFeatures,
        ],
    );
    let [_top_left, _bottom_left] = dock_state.main_surface_mut().split_below(
        left,
        0.65,
        vec![
            PanelId::DataLibrary,
            PanelId::SpectrumInfo,
            PanelId::SpectrumRois,
        ],
    );
    WorkspacePreset {
        id: "calibration".to_owned(),
        name: "Calibration & QA".to_owned(),
        built_in: true,
        locked: false,
        dock_state,
    }
}

fn build_measure_preset() -> WorkspacePreset {
    let mut dock_state = DockState::new(vec![PanelId::Measure]);
    let [_top, _bottom] = dock_state.main_surface_mut().split_below(
        NodeIndex::root(),
        0.72,
        vec![
            PanelId::Detectors,
            PanelId::RealTimeValues,
            PanelId::SpectrumInfo,
        ],
    );
    WorkspacePreset {
        id: "measure".to_owned(),
        name: "Measure".to_owned(),
        built_in: true,
        locked: false,
        dock_state,
    }
}

fn build_si_mode_preset() -> WorkspacePreset {
    WorkspacePreset {
        id: "si_mode".to_owned(),
        name: "SI Mode".to_owned(),
        built_in: true,
        locked: true,
        dock_state: DockState::new(vec![PanelId::Measure]),
    }
}

pub(crate) fn sanitize_dock_state_for_json(dock_state: &mut DockState<PanelId>) {
    for (_, node) in dock_state.iter_all_nodes_mut() {
        match node {
            Node::Empty => {}
            Node::Leaf(leaf) => {
                if !leaf.rect.is_finite() {
                    leaf.rect = Rect::ZERO;
                }
                if !leaf.viewport.is_finite() {
                    leaf.viewport = Rect::ZERO;
                }
                if !leaf.scroll.is_finite() {
                    leaf.scroll = 0.0;
                }
            }
            Node::Vertical(split) | Node::Horizontal(split) => {
                if !split.rect.is_finite() {
                    split.rect = Rect::ZERO;
                }
                if !split.fraction.is_finite() {
                    split.fraction = 0.5;
                }
            }
        }
    }
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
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

    fn collect_panels(preset: &WorkspacePreset) -> Vec<PanelId> {
        preset
            .dock_state
            .iter_all_tabs()
            .map(|(_, &panel)| panel)
            .collect()
    }

    #[test]
    fn built_in_presets_contain_expected_panels_and_si_mode_uses_measure() {
        assert_eq!(PanelId::ALL.len(), 20);
        let all_unique: HashSet<PanelId> = PanelId::ALL.iter().copied().collect();
        assert_eq!(all_unique.len(), 20);
        for panel in PanelId::ALL {
            assert!(!panel.title().is_empty());
            assert!(panel.closable());
        }

        let store = LayoutStore::default();
        let expected_ids = ["analysis", "survey", "calibration", "measure", "si_mode"];
        assert_eq!(store.presets().len(), expected_ids.len());
        for expected_id in expected_ids {
            let preset = store
                .preset(expected_id)
                .unwrap_or_else(|| panic!("missing built-in preset {expected_id}"));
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

    #[test]
    fn layout_store_round_trip_json_and_user_presets() {
        let dir = TempDirGuard::new("round_trip");
        let persistence = dir.path().join("app.ron");
        let layouts_path = LayoutStore::layouts_path_from_persistence(&persistence);
        assert_eq!(layouts_path, dir.path().join("layouts.json"));

        let mut store = LayoutStore::load_or_default(&layouts_path);
        assert_eq!(store.active_preset().id, "analysis");

        let custom_id = store.save_current_as("Dual Lab");
        assert_eq!(store.active_preset().id, custom_id);
        let expected_tabs = collect_panels(store.active_preset());
        assert!(!store.active_preset().built_in);
        assert!(!store.active_preset().locked);

        store.save(&layouts_path).expect("save layouts.json");
        assert!(layouts_path.exists());
        let tmp_path = dir.path().join("layouts.json.tmp");
        assert!(!tmp_path.exists(), "temp file must be renamed away");

        let mut reloaded = LayoutStore::load_or_default(&layouts_path);
        assert_eq!(reloaded.active_preset().id, custom_id);
        assert_eq!(reloaded.active_preset().name, "Dual Lab");
        assert_eq!(collect_panels(reloaded.active_preset()), expected_tabs);

        assert!(reloaded.rename_user_preset(&custom_id, "Dual Lab Renamed"));
        assert_eq!(reloaded.active_preset().name, "Dual Lab Renamed");
        assert!(reloaded.delete_user_preset(&custom_id));
        assert_eq!(reloaded.active_preset().id, "analysis");
    }

    #[test]
    fn layout_store_handles_corrupt_json_unknown_panel_and_schema_mismatch() {
        let dir = TempDirGuard::new("corrupt");

        // 1. Corrupt JSON
        let corrupt_path = dir.path().join("corrupt.json");
        let corrupt_raw = "{not valid json!!!";
        std::fs::write(&corrupt_path, corrupt_raw).expect("write corrupt json");
        let store = LayoutStore::load_or_default(&corrupt_path);
        assert_eq!(store.active_preset().id, "analysis");
        assert_eq!(store.presets().len(), 5);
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
        let store = LayoutStore::load_or_default(&valid_path);
        assert_eq!(store.active_preset().id, "analysis");
        assert_eq!(store.presets().len(), 5);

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
        let store = LayoutStore::load_or_default(&schema_path);
        assert_eq!(store.active_preset().id, "analysis");
        assert_eq!(store.presets().len(), 5);
    }

    #[test]
    fn reset_built_in_restores_factory_dock_state_and_protects_built_ins_from_delete() {
        let mut store = LayoutStore::default();
        for id in ["analysis", "survey", "calibration", "measure", "si_mode"] {
            assert!(
                !store.delete_user_preset(id),
                "built-in preset {id} must not be deletable"
            );
        }

        let default_analysis_tabs = collect_panels(store.preset("analysis").expect("analysis"));
        assert!(store.select_preset("analysis"));
        store.active_preset_mut().dock_state = DockState::new(vec![PanelId::Console]);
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
        store.active_preset_mut().dock_state = DockState::new(vec![PanelId::SystemLog]);
        store.reset_all_built_ins();
        assert!(store.preset(&custom_id).is_some());
        assert_ne!(
            collect_panels(store.preset("survey").expect("survey")),
            vec![PanelId::SystemLog]
        );
    }

    #[test]
    fn load_strict_reports_missing_malformed_and_schema_mismatch_errors() {
        let dir = TempDirGuard::new("load_strict");

        // 1. Missing file
        let missing = dir.path().join("does_not_exist.json");
        let err = LayoutStore::load_strict(&missing).expect_err("missing file must error");
        assert!(err.contains("Failed to read"), "unexpected error: {err}");

        // 2. Malformed JSON
        let malformed = dir.path().join("malformed.json");
        std::fs::write(&malformed, "{ not valid json").expect("write malformed");
        let err = LayoutStore::load_strict(&malformed).expect_err("malformed json must error");
        assert!(
            err.contains("Invalid layouts JSON"),
            "unexpected error: {err}"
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
        let err = LayoutStore::load_strict(&future_path).expect_err("schema mismatch must error");
        assert!(
            err.contains("Unsupported layouts schema_version"),
            "unexpected error: {err}"
        );

        // 4. Valid file loads cleanly and preserves user presets
        let loaded = LayoutStore::load_strict(&valid_path).expect("valid file must load");
        assert!(loaded.preset(&user_id).is_some());
    }
}
