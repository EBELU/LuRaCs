//! Shared Craft/egui UI foundation for the `LuRaCs` desktop workbench:
//! theme adapters, responsive layout primitives, viewport/modal chrome,
//! reusable widgets, UI action/selection types, and workspace layout presets.

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(clippy::too_many_lines)]
#![allow(dead_code, reason = "shared egui UI API used across frontend crates and tests")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

extern crate craft_ui_contract as craft_ui;

use std::sync::Arc;

use eframe::egui;

pub mod chrome;
pub mod events;
pub mod layout;
pub mod layouts;
pub mod theme_egui;
pub mod widgets;

pub use events::*;
pub use layouts::{
    CURRENT_SCHEMA_VERSION, LayoutStore, PanelId, WorkspacePreset, workspace_find_anchor,
    workspace_focus_or_open, workspace_is_panel_active, workspace_is_panel_open, workspace_panels,
    workspace_remove_panel,
};
pub use widgets::*;
pub use widgets::{menu_bar, modals, spectrum_plot};

/// Converts an `egui` key + modifiers pair into a canonical [`luracs_core::KeyChord`].
#[must_use]
pub fn egui_event_to_key_chord(
    ctx: &egui::Context,
    key: egui::Key,
    modifiers: &egui::Modifiers,
) -> Option<luracs_core::KeyChord> {
    let platform = craft_keymap::egui::platform(ctx);
    let craft_key = craft_keymap::Key::from_egui(key)?;
    let mods = craft_keymap::Mods::from_egui(modifiers, platform);
    luracs_core::KeyChord::from_craft(craft_keymap::Chord::new(mods, craft_key))
}

/// Installs the `craft-ui-contract` runtime plugin on `ctx` (no-op if already installed).
///
/// Must be called before the first UI pass so `craft-ui-widgets`, `craft-color-ui`,
/// and `craft-theme-editor` components receive pointer, keyboard, and overlay events.
pub fn install_craft_runtime(ctx: &egui::Context) {
    let spec = craft_ui_contract::InstallSpec::new(
        Default::default(),
        Arc::new(craft_window::system::NoWindows),
    );
    drop(craft_ui_contract::install(ctx, spec));
}
