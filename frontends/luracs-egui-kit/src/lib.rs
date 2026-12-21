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

/// Builds (once) and returns the static [`craft_ui_contract::runtime::commands::AppCatalog`]
/// containing every [`luracs_core::command_registry::CommandRegistry`] entry plus the parameterized
/// menu/palette commands (`file.recent.open`, `devices.ble.retry`, `workspace.preset.select_user`).
///
/// Every command is marked [`craft_keymap::Dispatch::App`] so `craft-ui-contract` resolves
/// labels and shortcut hints without intercepting `LuRaCs`'s own keyboard dispatch.
///
/// # Panics
///
/// Panics if the static command catalog contains duplicate IDs or a non-app scope.
#[must_use]
pub fn luracs_app_catalog() -> craft_ui_contract::runtime::commands::AppCatalog {
    static CATALOG: std::sync::OnceLock<craft_ui_contract::runtime::commands::AppCatalog> =
        std::sync::OnceLock::new();
    CATALOG
        .get_or_init(|| {
            use craft_keymap::{Binding, CommandDef, Dispatch, Scope, Trigger};
            use luracs_core::KeyChord;
            use luracs_core::command_registry::CommandRegistry;

            let mut defs: Vec<CommandDef> = CommandRegistry::all()
                .iter()
                .map(|spec| {
                    let mut def = CommandDef::new(spec.id, spec.label, Scope::app())
                        .with_path(vec![spec.category.label().to_owned(), spec.label.to_owned()])
                        .with_dispatch(Dispatch::App);
                    if let Some(shortcut) = spec.shortcut
                        && let Some(chord) = KeyChord::parse(shortcut)
                    {
                        def = def.with_default(Binding::new(Trigger::single(chord.as_craft())));
                    }
                    def
                })
                .collect();

            for (id, label, category) in [
                ("file.recent.open", "Open Recent File", "File"),
                ("devices.ble.retry", "Retry Bluetooth Connection", "Devices"),
                (
                    "workspace.preset.select_user",
                    "Select Workspace Preset",
                    "Workspace",
                ),
                ("palette.exec", "Execute Palette Command", "Options"),
            ] {
                defs.push(
                    CommandDef::new(id, label, Scope::app())
                        .with_path(vec![category.to_owned(), label.to_owned()])
                        .with_dispatch(Dispatch::App),
                );
            }

            craft_ui_contract::runtime::commands::AppCatalog::new(defs, 1)
                .expect("LuRaCs static command catalog must have unique app-scoped IDs")
        })
        .clone()
}

/// Installs the `craft-ui-contract` runtime plugin and Craft `Inter` UI font stack on `ctx`
/// (no-op if already installed).
///
/// Must be called before the first UI pass so `craft-ui-widgets`, `craft-color-ui`,
/// and `craft-theme-editor` components receive pointer, keyboard, and overlay events,
/// and so proportional (`Inter-Regular`), semibold (`Inter-SemiBold`), monospace (`Hack`),
/// and emoji fallback chains are registered with accurate `StackFacts`.
/// Configures the detected windowing backend (e.g. Wayland vs. X11) and desktop
/// double-click preference so Craft's pointer-hold and windowing commands match the
/// host compositor.
pub fn install_craft_runtime(ctx: &egui::Context) {
    let mut spec = craft_ui_contract::InstallSpec::new(
        Default::default(),
        Arc::new(craft_window::system::NoWindows),
    );
    spec.shell_info = spec
        .shell_info
        .backend(craft_window::desktop::Backend::from_env())
        .double_click(craft_window::desktop::double_click());
    if craft_ui_contract::install(ctx, spec).is_ok() {
        use craft_ui_contract::fonts::{Emoji, I18nScripts, UiFonts, noto_emoji};
        let mut emoji = Emoji::default();
        emoji.monochrome = noto_emoji();
        UiFonts::new(&I18nScripts).emoji(emoji).install(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luracs_app_catalog_registers_all_commands_and_dynamic_ids() {
        let catalog = luracs_app_catalog();
        let ids: std::collections::HashSet<&str> = catalog
            .defs()
            .iter()
            .map(|d| d.command.id.as_str())
            .collect();
        for spec in luracs_core::command_registry::CommandRegistry::all() {
            assert!(
                ids.contains(spec.id),
                "missing CommandRegistry ID in AppCatalog: {}",
                spec.id
            );
        }
        for dynamic_id in [
            "file.recent.open",
            "devices.ble.retry",
            "workspace.preset.select_user",
            "palette.exec",
        ] {
            assert!(
                ids.contains(dynamic_id),
                "missing dynamic command ID in AppCatalog: {dynamic_id}"
            );
        }
    }

    #[test]
    fn install_craft_runtime_installs_inter_regular_and_semibold_families() {
        let ctx = egui::Context::default();
        install_craft_runtime(&ctx);
        // Second call must be a safe, idempotent no-op.
        install_craft_runtime(&ctx);

        assert!(
            craft_ui_contract::fonts::covers_language(&ctx, "en", false),
            "Craft UiFonts stack must be installed and cover English without relying on OS fonts"
        );

        ctx.run_ui(egui::RawInput::default(), |_ui| {})
            .textures_delta
            .clear();

        let semibold_family = egui::FontFamily::Name(craft_ui_contract::fonts::SEMIBOLD.into());
        let (prop_head, semibold_head) = ctx.fonts(|fonts| {
            let defs = fonts.definitions();
            (
                defs.families
                    .get(&egui::FontFamily::Proportional)
                    .and_then(|chain| chain.first())
                    .cloned(),
                defs.families
                    .get(&semibold_family)
                    .and_then(|chain| chain.first())
                    .cloned(),
            )
        });

        assert_eq!(prop_head.as_deref(), Some("Inter-Regular"));
        assert_eq!(semibold_head.as_deref(), Some("Inter-SemiBold"));
    }
}
