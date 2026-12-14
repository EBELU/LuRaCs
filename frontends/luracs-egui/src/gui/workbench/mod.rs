pub mod command_palette;
pub mod connections_hub;
pub mod inspector;
pub mod layouts;
pub mod rail;
pub mod ribbon;
pub mod viewer;

use std::path::{Path, PathBuf};

use egui_dock::{DockState, Node, NodeIndex, Surface};

pub use command_palette::{CommandPaletteState, PaletteCommand};
pub use connections_hub::{
    ConnectionTab, ConnectionsHubContext, ConnectionsHubOutcome, ConnectionsHubState,
};
pub use inspector::{InspectorContext, SelectionContext, render_inspector};
pub use layouts::{CURRENT_SCHEMA_VERSION, LayoutStore, PanelId, WorkspacePreset};
pub use rail::{ACTIVITY_RAIL_WIDTH, RailAction, RailViewState, render_activity_rail};
pub use ribbon::{
    RibbonAction, RibbonState, RibbonTelemetry, StatusStripInfo, render_ribbon, render_status_strip,
};
pub use viewer::{DockModalFlags, WorkbenchTabViewer};

/// Lightweight structural snapshot of a [`DockState`] used to detect user layout edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockLayoutFingerprint {
    surfaces: Vec<SurfaceFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SurfaceFingerprint {
    window_rect_bits: Option<[u32; 4]>,
    nodes: Vec<NodeFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NodeFingerprint {
    Empty,
    Leaf {
        tabs: Vec<PanelId>,
        active: usize,
        collapsed: bool,
    },
    Vertical(u32),
    Horizontal(u32),
}

impl DockLayoutFingerprint {
    #[must_use]
    pub fn capture(dock_state: &DockState<PanelId>) -> Self {
        let mut surfaces = Vec::new();
        for surface in dock_state.iter_surfaces() {
            let window_rect_bits = match surface {
                Surface::Window(_, state) => {
                    let rect = state.rect();
                    Some([
                        rect.min.x.to_bits(),
                        rect.min.y.to_bits(),
                        rect.max.x.to_bits(),
                        rect.max.y.to_bits(),
                    ])
                }
                Surface::Empty | Surface::Main(_) => None,
            };
            let mut nodes = Vec::new();
            if let Some(tree) = surface.node_tree() {
                for node in tree.iter() {
                    let fp = match node {
                        Node::Empty => NodeFingerprint::Empty,
                        Node::Leaf(leaf) => NodeFingerprint::Leaf {
                            tabs: leaf.tabs.clone(),
                            active: leaf.active.0,
                            collapsed: leaf.collapsed,
                        },
                        Node::Vertical(split) => NodeFingerprint::Vertical(split.fraction.to_bits()),
                        Node::Horizontal(split) => {
                            NodeFingerprint::Horizontal(split.fraction.to_bits())
                        }
                    };
                    nodes.push(fp);
                }
            }
            surfaces.push(SurfaceFingerprint {
                window_rect_bits,
                nodes,
            });
        }
        Self { surfaces }
    }
}

/// Returns `true` if `panel` is currently the active tab of a non-collapsed leaf
/// in any surface (main or floating window) of `dock_state`.
#[must_use]
pub fn is_panel_active_in_dock(dock_state: &DockState<PanelId>, panel: PanelId) -> bool {
    for surface in dock_state.iter_surfaces() {
        if let Some(tree) = surface.node_tree() {
            for node in tree.iter() {
                if let Node::Leaf(leaf) = node
                    && !leaf.collapsed
                    && leaf.tabs.get(leaf.active.0) == Some(&panel)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Runtime workbench state owning the active [`LayoutStore`] and persistence lifecycle.
#[derive(Debug, Clone)]
pub struct WorkbenchState {
    pub store: LayoutStore,
    pub layouts_path: PathBuf,
    pub pre_si_preset_id: Option<String>,
    pub selection: SelectionContext,
    pub dirty: bool,
}

impl WorkbenchState {
    /// Loads `layouts.json` from `layouts_path`, falling back to built-in defaults.
    #[must_use]
    pub fn load(layouts_path: PathBuf) -> Self {
        let store = LayoutStore::load_or_default(&layouts_path);
        Self {
            store,
            layouts_path,
            pre_si_preset_id: None,
            selection: SelectionContext::None,
            dirty: false,
        }
    }

    /// Derives `layouts.json` next to `persistence_file` and loads the store.
    #[must_use]
    pub fn from_persistence_file(persistence_file: &Path) -> Self {
        let layouts_path = LayoutStore::layouts_path_from_persistence(persistence_file);
        Self::load(layouts_path)
    }

    #[must_use]
    pub fn active_preset(&self) -> &WorkspacePreset {
        self.store.active_preset()
    }

    pub fn active_preset_mut(&mut self) -> &mut WorkspacePreset {
        self.store.active_preset_mut()
    }

    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.store.active_preset().locked
    }

    /// Switches to `id` and persists `layouts.json` immediately on success.
    pub fn select_preset(&mut self, id: &str) -> bool {
        if self.store.select_preset(id) {
            self.dirty = true;
            self.save_if_dirty();
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn is_panel_open(&self, panel: PanelId) -> bool {
        self.store
            .active_preset()
            .dock_state
            .find_tab(&panel)
            .is_some()
    }

    #[must_use]
    pub fn is_panel_active(&self, panel: PanelId) -> bool {
        is_panel_active_in_dock(&self.store.active_preset().dock_state, panel)
    }

    /// Focuses `panel` if already open, or appends it to the focused (or first) leaf
    /// when the active preset is unlocked.
    pub fn focus_or_open(&mut self, panel: PanelId) {
        let preset = self.store.active_preset_mut();
        if let Some(tab_path) = preset.dock_state.find_tab(&panel) {
            if let Some(leaf) = preset.dock_state[tab_path.surface][tab_path.node].get_leaf_mut() {
                leaf.collapsed = false;
            }
            let _ = preset.dock_state.set_active_tab(tab_path);
            preset
                .dock_state
                .set_focused_node_and_surface(tab_path.node_path());
            return;
        }
        if preset.locked {
            return;
        }
        if preset.dock_state.focused_leaf().is_some() {
            preset.dock_state.push_to_focused_leaf(panel);
        } else {
            preset.dock_state.push_to_first_leaf(panel);
        }
        if let Some(tab_path) = preset.dock_state.find_tab(&panel) {
            if let Some(leaf) = preset.dock_state[tab_path.surface][tab_path.node].get_leaf_mut() {
                leaf.collapsed = false;
            }
            let _ = preset.dock_state.set_active_tab(tab_path);
            preset
                .dock_state
                .set_focused_node_and_surface(tab_path.node_path());
        }
        self.dirty = true;
    }

    /// Focuses `panel` if already open, or appends it to `preferred_leaf` (falling back
    /// to focused/first leaf) when unlocked.
    pub(crate) fn focus_or_open_in_leaf(&mut self, panel: PanelId, preferred_leaf: Option<NodeIndex>) {
        let preset = self.store.active_preset_mut();
        if let Some(tab_path) = preset.dock_state.find_tab(&panel) {
            if let Some(leaf) = preset.dock_state[tab_path.surface][tab_path.node].get_leaf_mut() {
                leaf.collapsed = false;
            }
            let _ = preset.dock_state.set_active_tab(tab_path);
            preset
                .dock_state
                .set_focused_node_and_surface(tab_path.node_path());
            return;
        }
        if preset.locked {
            return;
        }
        if let Some(leaf_idx) = preferred_leaf
            && let Some(leaf) = preset.dock_state.main_surface_mut()[leaf_idx].get_leaf_mut()
        {
            leaf.collapsed = false;
            leaf.append_tab(panel);
        } else if preset.dock_state.focused_leaf().is_some() {
            preset.dock_state.push_to_focused_leaf(panel);
        } else {
            preset.dock_state.push_to_first_leaf(panel);
        }
        if let Some(tab_path) = preset.dock_state.find_tab(&panel) {
            if let Some(leaf) = preset.dock_state[tab_path.surface][tab_path.node].get_leaf_mut() {
                leaf.collapsed = false;
            }
            let _ = preset.dock_state.set_active_tab(tab_path);
            preset
                .dock_state
                .set_focused_node_and_surface(tab_path.node_path());
        }
        self.dirty = true;
    }

    /// Closes `panel` if open, or opens & focuses it if closed (no-op in locked presets).
    pub fn toggle_panel(&mut self, panel: PanelId) {
        if self.is_locked() {
            return;
        }
        let existing = self.store.active_preset().dock_state.find_tab(&panel);
        if let Some(tab_path) = existing {
            self.store.active_preset_mut().dock_state.remove_tab(tab_path);
            self.dirty = true;
        } else {
            self.focus_or_open(panel);
        }
    }

    /// Switches to the locked `si_mode` preset, remembering the previous preset ID.
    pub fn enter_si_mode(&mut self) {
        if self.store.active_preset_id() != "si_mode" {
            self.pre_si_preset_id = Some(self.store.active_preset_id().to_owned());
        }
        if self.store.select_preset("si_mode") {
            self.dirty = true;
            self.save_if_dirty();
        }
    }

    /// Restores the preset that was active before [`Self::enter_si_mode`], falling back to `analysis`.
    pub fn exit_si_mode(&mut self) {
        let target = self
            .pre_si_preset_id
            .take()
            .filter(|id| id != "si_mode")
            .unwrap_or_else(|| "analysis".to_owned());
        if !self.store.select_preset(&target) {
            self.store.select_preset("analysis");
        }
        self.dirty = true;
        self.save_if_dirty();
    }

    pub const fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Saves `layouts.json` atomically if the workbench layout has unsaved changes.
    pub fn save_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        match self.store.save(&self.layouts_path) {
            Ok(()) => {
                self.dirty = false;
            }
            Err(err) => {
                tracing::warn!(
                    path = %self.layouts_path.display(),
                    %err,
                    "Failed to save layouts.json"
                );
                self.dirty = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;
    use egui_kittest::Harness;

    use super::*;
    use crate::app::EguiApp;
    use crate::app::tests::make_headless_app;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "luracs_workbench_state_{label}_{}",
                std::process::id()
            ));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp test directory");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn focus_or_open_reuses_existing_tab_without_duplicates() {
        let dir = TempDirGuard::new("focus_or_open");
        let layouts_path = dir.0.join("layouts.json");
        let mut wb = WorkbenchState::load(layouts_path);

        // Spectrum is already open in the default analysis preset.
        let before_count = wb
            .store
            .active_preset()
            .dock_state
            .iter_all_tabs()
            .filter(|&(_, &p)| p == PanelId::Spectrum)
            .count();
        assert_eq!(before_count, 1);

        wb.focus_or_open(PanelId::Spectrum);
        let after_existing = wb
            .store
            .active_preset()
            .dock_state
            .iter_all_tabs()
            .filter(|&(_, &p)| p == PanelId::Spectrum)
            .count();
        assert_eq!(after_existing, 1);

        // SpectrumDerivatives is not open initially; opening twice must only add it once.
        wb.focus_or_open(PanelId::SpectrumDerivatives);
        wb.focus_or_open(PanelId::SpectrumDerivatives);
        let deriv_count = wb
            .store
            .active_preset()
            .dock_state
            .iter_all_tabs()
            .filter(|&(_, &p)| p == PanelId::SpectrumDerivatives)
            .count();
        assert_eq!(deriv_count, 1);
        assert!(wb.dirty);

        // Toggle closes it, then reopens it cleanly.
        wb.toggle_panel(PanelId::SpectrumDerivatives);
        assert!(!wb.is_panel_open(PanelId::SpectrumDerivatives));
        wb.toggle_panel(PanelId::SpectrumDerivatives);
        assert!(wb.is_panel_open(PanelId::SpectrumDerivatives));
    }

    #[test]
    fn si_mode_roundtrip_restores_previous_preset() {
        let dir = TempDirGuard::new("si_roundtrip");
        let layouts_path = dir.0.join("layouts.json");
        let mut wb = WorkbenchState::load(layouts_path.clone());

        assert!(wb.select_preset("survey"));
        assert_eq!(wb.store.active_preset_id(), "survey");
        assert!(layouts_path.exists(), "preset switch should save layouts.json");

        wb.enter_si_mode();
        assert_eq!(wb.store.active_preset_id(), "si_mode");
        assert!(wb.store.active_preset().locked);
        assert_eq!(wb.pre_si_preset_id.as_deref(), Some("survey"));

        // Entering SI mode again must not overwrite pre_si_preset_id with "si_mode".
        wb.enter_si_mode();
        assert_eq!(wb.pre_si_preset_id.as_deref(), Some("survey"));

        wb.exit_si_mode();
        assert_eq!(wb.store.active_preset_id(), "survey");
        assert!(!wb.store.active_preset().locked);
        assert!(wb.pre_si_preset_id.is_none());
    }

    #[test]
    fn dock_shell_renders_all_presets_without_panic() {
        let dir = TempDirGuard::new("all_presets");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        for preset_id in ["analysis", "survey", "calibration", "measure", "si_mode"] {
            assert!(harness.state_mut().gui.workbench.select_preset(preset_id));
            harness.run();
            assert!(
                !harness.state().gui.last_panel_rects.is_empty(),
                "preset {preset_id} must render at least one panel"
            );
        }
    }
}
