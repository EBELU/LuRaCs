//! Craft dockable workbench shell, layout presets, command palette, inspector, and chrome.

pub mod command_palette;
pub mod connections_hub;
pub mod inspector;
pub mod ribbon;
pub mod viewer;

use std::path::{Path, PathBuf};

use craft_behavior::dock::Workspace;
use craft_ui_contract::contract::Tracked;

pub use command_palette::{CommandPaletteState, PaletteCommand};
pub use connections_hub::{
    ConnectionTab, ConnectionsHubContext, ConnectionsHubOutcome, ConnectionsHubState,
};
pub use inspector::{InspectorContext, render_inspector};
pub use layouts::{
    CURRENT_SCHEMA_VERSION, LayoutStore, PanelId, WorkspacePreset, workspace_find_anchor,
    workspace_focus_or_open, workspace_is_panel_active, workspace_is_panel_open, workspace_panels,
    workspace_remove_panel,
};
pub use luracs_egui_kit::SelectionContext;
pub use luracs_egui_kit::layouts;
pub use ribbon::{
    RibbonAction, RibbonState, RibbonTelemetry, StatusStripInfo, render_menu_bar,
    render_options_bar, render_status_strip,
};
pub use viewer::{DockModalState, WorkbenchPanelSpecs, WorkbenchTabViewer};

/// Runtime workbench state owning the active [`LayoutStore`] and persistence lifecycle.
#[derive(Debug)]
pub struct WorkbenchState {
    /// `true` when the dock tree or preset list has unsaved changes.
    pub dirty: bool,
    /// Panel currently holding focus in the active dock area.
    pub focused_panel: Option<PanelId>,
    /// On-disk path to `layouts.json` derived from `persistence_file`.
    pub layouts_path: PathBuf,
    /// Tracked [`WorkbenchPanelSpecs`] shared with `craft_ui_patterns::patterns::dock::DockArea`.
    pub panel_specs: Tracked<WorkbenchPanelSpecs>,
    /// Preset ID remembered before entering locked SI Mode so exiting restores it.
    pub pre_si_preset_id: Option<String>,
    /// Currently inspected entity driving [`PanelId::Inspector`].
    pub selection: SelectionContext,
    /// Active and user-saved workspace presets persisted in `layouts.json`.
    pub store: LayoutStore,
}

impl WorkbenchState {
    /// Returns a reference to the currently active [`WorkspacePreset`].
    #[must_use]
    pub fn active_preset(&self) -> &WorkspacePreset {
        self.store.active_preset()
    }

    /// Returns a mutable reference to the currently active [`WorkspacePreset`].
    pub fn active_preset_mut(&mut self) -> &mut WorkspacePreset {
        self.store.active_preset_mut()
    }

    /// Switches to the locked `si_mode` preset, remembering the previous preset ID.
    pub fn enter_si_mode(&mut self) {
        // INVARIANT: Guard against re-entry so repeated calls never overwrite
        // `pre_si_preset_id` with `"si_mode"`.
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

    /// Returns the first open panel in `candidates` found in the active dock tree, usable as an anchor.
    #[must_use]
    pub fn find_first_leaf_with_any(&self, candidates: &[PanelId]) -> Option<PanelId> {
        workspace_find_anchor(&self.store.active_preset().dock_state, candidates)
    }

    /// Focuses `panel` if already open, or appends it to the focused (or first) group
    /// when the active preset is unlocked.
    pub fn focus_or_open(&mut self, panel: PanelId) {
        let anchor = self.focused_panel;
        self.focus_or_open_in_leaf(panel, anchor);
    }

    /// Focuses `panel` if already open, or appends it beside `preferred_anchor` (falling back
    /// to first active panel) when unlocked.
    pub(crate) fn focus_or_open_in_leaf(
        &mut self,
        panel: PanelId,
        preferred_anchor: Option<PanelId>,
    ) {
        let preset = self.store.active_preset_mut();
        if !workspace_is_panel_open(&preset.dock_state, panel) && preset.locked {
            return;
        }
        if workspace_focus_or_open(&mut preset.dock_state, panel, preferred_anchor) {
            self.focused_panel = Some(panel);
            self.dirty = true;
        }
    }

    /// Returns the currently focused tab's [`PanelId`], if any.
    #[must_use]
    pub fn focused_tab(&self) -> Option<PanelId> {
        let ws = &self.store.active_preset().dock_state;
        self.focused_panel
            .filter(|panel| workspace_is_panel_open(ws, *panel))
            .or_else(|| {
                ws.layout()
                    .root
                    .as_ref()
                    .and_then(craft_behavior::dock::first_active)
                    .copied()
            })
    }

    /// Derives `layouts.json` next to `persistence_file` and loads the store.
    #[must_use]
    pub fn from_persistence_file(persistence_file: &Path) -> Self {
        let layouts_path = LayoutStore::layouts_path_from_persistence(persistence_file);
        Self::load(layouts_path)
    }

    /// Returns `true` when the active preset is locked (e.g. `si_mode`).
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.store.active_preset().locked
    }

    /// Returns `true` if `panel` is currently the active tab of its group.
    #[must_use]
    pub fn is_panel_active(&self, panel: PanelId) -> bool {
        workspace_is_panel_active(&self.store.active_preset().dock_state, panel)
    }

    /// Returns `true` if `panel` exists anywhere in the active preset's dock tree.
    #[must_use]
    pub fn is_panel_open(&self, panel: PanelId) -> bool {
        workspace_is_panel_open(&self.store.active_preset().dock_state, panel)
    }

    /// Loads `layouts.json` from `layouts_path`, falling back to built-in defaults.
    #[must_use]
    pub fn load(layouts_path: PathBuf) -> Self {
        let store = LayoutStore::load_or_default(&layouts_path);
        let locked = store.active_preset().locked;
        let focused_panel = workspace_panels(&store.active_preset().dock_state)
            .into_iter()
            .next();
        Self {
            store,
            layouts_path,
            pre_si_preset_id: None,
            selection: SelectionContext::None,
            focused_panel,
            panel_specs: Tracked::new(WorkbenchPanelSpecs { locked }),
            dirty: false,
        }
    }

    /// Marks the layout store as having unsaved changes.
    pub const fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Removes `panel` from whichever group owns it (no-op in locked presets).
    pub fn remove_tab(&mut self, panel: PanelId) -> bool {
        if self.is_locked() {
            return false;
        }
        if workspace_remove_panel(&mut self.store.active_preset_mut().dock_state, panel) {
            if self.focused_panel == Some(panel) {
                self.focused_panel = None;
            }
            self.dirty = true;
            true
        } else {
            false
        }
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

    /// Closes `panel` if open, or opens & focuses it if closed (no-op in locked presets).
    pub fn toggle_panel(&mut self, panel: PanelId) {
        if self.is_locked() {
            return;
        }
        if self.is_panel_open(panel) {
            let _ = self.remove_tab(panel);
        } else {
            self.focus_or_open(panel);
        }
    }
}

/// Returns `true` if `panel` is currently the active tab of its group in `dock_state`.
#[must_use]
pub fn is_panel_active_in_dock(dock_state: &Workspace<PanelId>, panel: PanelId) -> bool {
    workspace_is_panel_active(dock_state, panel)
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
    fn dock_shell_renders_all_presets_without_panic() {
        let dir = TempDirGuard::new("all_presets");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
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

    #[test]
    fn focus_or_open_reuses_existing_tab_without_duplicates() {
        let dir = TempDirGuard::new("focus_or_open");
        let layouts_path = dir.0.join("layouts.json");
        let mut wb = WorkbenchState::load(layouts_path);

        // Spectrum is already open in the default analysis preset.
        let before_count = workspace_panels(&wb.store.active_preset().dock_state)
            .into_iter()
            .filter(|&panel| panel == PanelId::Spectrum)
            .count();
        assert_eq!(before_count, 1);

        wb.focus_or_open(PanelId::Spectrum);
        let after_existing = workspace_panels(&wb.store.active_preset().dock_state)
            .into_iter()
            .filter(|&panel| panel == PanelId::Spectrum)
            .count();
        assert_eq!(after_existing, 1);

        // SpectrumDerivatives is not open initially; opening twice must only add it once.
        wb.focus_or_open(PanelId::SpectrumDerivatives);
        wb.focus_or_open(PanelId::SpectrumDerivatives);
        let deriv_count = workspace_panels(&wb.store.active_preset().dock_state)
            .into_iter()
            .filter(|&panel| panel == PanelId::SpectrumDerivatives)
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
    fn is_panel_active_in_dock_reflects_active_tab() {
        let dir = TempDirGuard::new("active_in_dock");
        let wb = WorkbenchState::load(dir.0.join("layouts.json"));
        let dock_state = &wb.store.active_preset().dock_state;
        assert!(is_panel_active_in_dock(dock_state, PanelId::Spectrum));
        assert!(!is_panel_active_in_dock(dock_state, PanelId::Calibration));
    }

    #[test]
    fn si_mode_roundtrip_restores_previous_preset() {
        let dir = TempDirGuard::new("si_roundtrip");
        let layouts_path = dir.0.join("layouts.json");
        let mut wb = WorkbenchState::load(layouts_path.clone());

        assert!(wb.select_preset("survey"));
        assert_eq!(wb.store.active_preset_id(), "survey");
        assert!(
            layouts_path.exists(),
            "preset switch should save layouts.json"
        );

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
}
