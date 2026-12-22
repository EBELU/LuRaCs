//! Fuzzy-searchable Command Palette (`Ctrl+K` / `Cmd+K`), powered directly by
//! [`craft_ui_patterns::patterns::panels::CommandPalette`] and
//! [`craft_ui_widgets::menu::SearchIndex`].

use std::path::PathBuf;

use craft_keymap::CommandRef;
use craft_ui_contract::contract::Bind;
use craft_ui_contract::runtime::env::Env;
use craft_ui_patterns::patterns::panels::{CommandPalette, PaletteState};
use craft_ui_widgets::menu::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use eframe::egui;
use luracs_core::command_registry::{AvailabilityContext, CommandCategory, CommandRegistry};

use super::WorkspacePreset;

const PALETTE_EXEC_CMD: &str = "palette.exec";

/// Runtime state for the centered `Ctrl+K` / `Cmd+K` Command Palette overlay.
#[derive(Debug, Default)]
pub struct CommandPaletteState {
    open: bool,
    recents: Vec<CommandRef>,
    state: PaletteState,
}

/// Action emitted when the user selects an item in [`CommandPaletteState`].
///
/// Static [`CommandRegistry`] entries emit their canonical `&'static str` ID directly;
/// only dynamic user-created presets and history entries carry runtime payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteCommand {
    /// Static command ID from [`CommandRegistry`].
    Command(&'static str),
    /// Imports a previously opened file path from recent history.
    OpenRecentFile(PathBuf),
    /// Retries connecting to a recently paired Bluetooth detector by name.
    RetryBluetooth(String),
    /// Activates a user-created workspace preset by its ID.
    SelectUserPreset(String),
}

/// Contextual inputs required to render [`CommandPaletteState`].
#[derive(Debug, Clone, Copy)]
pub struct PaletteContext<'ctx> {
    /// `true` when the active preset is built-in (enables `workspace.preset.reset`).
    pub active_is_builtin: bool,
    /// Live availability flags gating static [`CommandRegistry`] entries.
    pub availability: AvailabilityContext,
    /// `true` when a foreground root modal is open above the palette and owns keyboard input.
    pub blocked_by_modal: bool,
    /// Active keymap used to format shortcut hints alongside each entry.
    pub keymap: &'ctx luracs_core::Keymap,
    /// All built-in and user-saved workspace presets.
    pub presets: &'ctx [WorkspacePreset],
    /// Recently connected Bluetooth detector names shown as retry entries.
    pub recent_connections: &'ctx [String],
    /// Recently opened file paths shown as quick-open entries.
    pub recent_files: &'ctx [PathBuf],
}

impl CommandPaletteState {
    /// Closes the command palette overlay.
    pub const fn close(&mut self) {
        self.open = false;
    }

    /// Returns `true` while the command palette overlay is open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub(crate) fn matched_labels(
        &self,
        presets: &[WorkspacePreset],
        recent_files: &[PathBuf],
        recent_connections: &[String],
        availability: AvailabilityContext,
        active_is_builtin: bool,
    ) -> Vec<String> {
        let default_keymap = luracs_core::Keymap::new();
        let entries = build_catalog(
            presets,
            recent_files,
            recent_connections,
            availability,
            &default_keymap,
            active_is_builtin,
            craft_keymap::Platform::current().is_mac(),
        );
        let query = self.state.query.trim().to_owned();
        if query.is_empty() {
            return entries
                .iter()
                .map(|entry| entry.label().as_str().to_owned())
                .collect();
        }
        let mut labels = Vec::new();
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui(|ui| {
                let env = Env::of(ui);
                let view = env.view();
                let synonyms = Synonyms::of(&view.words::<SearchWords>());
                let index = SearchIndex::new(&view, &entries, &synonyms);
                labels = craft_ui_widgets::menu::rank(&index, &query, &[], &|_| 0)
                    .into_iter()
                    .filter_map(|at| entries.get(at))
                    .map(|entry| entry.label().as_str().to_owned())
                    .collect();
            });
        harness.step();
        drop(harness);
        labels
    }

    /// Creates a closed [`CommandPaletteState`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens the palette, clearing the previous query and selection.
    pub fn open(&mut self) {
        self.open = true;
        self.state = PaletteState::default();
    }

    #[cfg(test)]
    pub(crate) fn set_query_for_test(&mut self, query: &str) {
        self.state.query = query.to_owned();
        self.state.selected = None;
    }

    /// Renders the command palette overlay when open via
    /// [`craft_ui_patterns::patterns::panels::CommandPalette`] and returns the
    /// selected [`PaletteCommand`] if the user activated an entry this frame.
    pub fn show(&mut self, ui: &mut egui::Ui, input: PaletteContext<'_>) -> Option<PaletteCommand> {
        if !self.open {
            return None;
        }

        // INVARIANT: While a foreground root `ModalShell` is open above the palette,
        // the modal retains keyboard and Escape precedence; keep `self.open == true`
        // so the palette reappears once the modal closes.
        if input.blocked_by_modal {
            return None;
        }

        // INVARIANT: A single Escape closes the palette immediately even when a
        // search query is non-empty.
        if crate::gui::chrome::consume_escape(ui.ctx()) {
            self.close();
            return None;
        }

        let is_mac = craft_keymap::egui::platform(ui.ctx()).is_mac();
        let entries = build_catalog(
            input.presets,
            input.recent_files,
            input.recent_connections,
            input.availability,
            input.keymap,
            input.active_is_builtin,
            is_mac,
        );

        let env = Env::of(ui);
        let view = env.view();
        let synonyms = Synonyms::of(&view.words::<SearchWords>());
        let index = SearchIndex::new(&view, &entries, &synonyms);

        let output = CommandPalette::new("Commands", &entries, &index, Bind::bound(&mut self.open))
            .state(Bind::bound(&mut self.state))
            .recents(Bind::bound(&mut self.recents))
            .placeholder("Type a panel, preset, or command...")
            .show(ui);

        output
            .picked
            .and_then(|cmd| palette_command_for_ref(&cmd, input.recent_files))
    }

    /// Toggles the command palette between open and closed states.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }
}

fn build_catalog(
    presets: &[WorkspacePreset],
    recent_files: &[PathBuf],
    recent_connections: &[String],
    availability: AvailabilityContext,
    keymap: &luracs_core::Keymap,
    active_is_builtin: bool,
    is_mac: bool,
) -> Vec<HelpEntry> {
    let capacity = CommandRegistry::all()
        .len()
        .saturating_add(presets.len())
        .saturating_add(recent_files.len())
        .saturating_add(recent_connections.len());
    let mut entries = Vec::with_capacity(capacity);

    // 1. Canonical static catalog from CommandRegistry, filtered by live AvailabilityContext.
    push_registry_entries(&mut entries, availability, keymap, active_is_builtin, is_mac);

    // 2. Dynamic user-created workspace presets (omitted in locked SI Mode).
    if !availability.si_mode {
        for preset in presets
            .iter()
            .filter(|preset| !preset.locked && !preset.built_in)
        {
            let cmd = CommandRef::with_params(
                PALETTE_EXEC_CMD,
                serde_json::json!({ "kind": "preset", "id": preset.id }),
            );
            entries.push(
                HelpEntry::new(cmd, format!("Preset: {}", preset.name))
                    .with_path(["Preset"])
                    .with_tie_order(1),
            );
        }
    }

    // 3. Dynamic recent files & recent BLE connections.
    push_recent_entries(&mut entries, recent_files, recent_connections);

    entries
}

fn format_menu_label(
    spec_id: &str,
    category_label: &str,
    spec_label: &str,
    si_mode: bool,
) -> String {
    if spec_id == "options.si_mode.toggle" {
        if si_mode {
            "Options: Exit SI Mode".to_owned()
        } else {
            "Options: Enter SI Mode".to_owned()
        }
    } else {
        format!("{category_label}: {spec_label}")
    }
}

fn push_recent_entries(
    entries: &mut Vec<HelpEntry>,
    recent_files: &[PathBuf],
    recent_connections: &[String],
) {
    for (idx, path) in recent_files.iter().enumerate() {
        let name = path
            .file_name()
            .and_then(|file_name| file_name.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        let cmd = CommandRef::with_params(
            PALETTE_EXEC_CMD,
            serde_json::json!({ "kind": "recent_file", "index": idx }),
        );
        entries.push(
            HelpEntry::new(cmd, format!("File: Open Recent - {name}"))
                .with_path(["Menu"])
                .with_tie_order(2),
        );
    }
    for name in recent_connections {
        let cmd = CommandRef::with_params(
            PALETTE_EXEC_CMD,
            serde_json::json!({ "kind": "retry_ble", "name": name }),
        );
        entries.push(
            HelpEntry::new(cmd, format!("Devices: Retry Bluetooth - {name}"))
                .with_path(["Menu"])
                .with_tie_order(2),
        );
    }
}

fn push_registry_entries(
    entries: &mut Vec<HelpEntry>,
    availability: AvailabilityContext,
    keymap: &luracs_core::Keymap,
    active_is_builtin: bool,
    is_mac: bool,
) {
    for spec in CommandRegistry::all() {
        // Intentionally omitted inside the palette itself (it is already open).
        if spec.id == "options.command_palette.open" {
            continue;
        }
        if spec.id == "workspace.preset.reset" && !active_is_builtin {
            continue;
        }
        if !CommandRegistry::is_enabled(spec, &availability) {
            continue;
        }
        let (label, badge, tie_order) = match spec.category {
            CommandCategory::Panel => (format!("Panel: {}", spec.label), "Panel", 0),
            CommandCategory::Workspace => (spec.label.to_owned(), "Preset", 1),
            CommandCategory::File
            | CommandCategory::View
            | CommandCategory::Detector
            | CommandCategory::Devices
            | CommandCategory::GammaTools
            | CommandCategory::Tools
            | CommandCategory::Options
            | CommandCategory::Help => (
                format_menu_label(spec.id, spec.category.label(), spec.label, availability.si_mode),
                "Menu",
                2,
            ),
        };
        let cmd = CommandRef::with_params(
            PALETTE_EXEC_CMD,
            serde_json::json!({ "kind": "command", "id": spec.id }),
        );
        let mut entry = HelpEntry::new(cmd, label)
            .with_path([badge])
            .with_tie_order(tie_order);
        if let Some(shortcut) = keymap.effective_label(spec.id, is_mac) {
            entry = entry.with_home(format!("{badge} · {shortcut}"));
        }
        entries.push(entry);
    }
}

fn palette_command_for_ref(
    command: &CommandRef,
    recent_files: &[PathBuf],
) -> Option<PaletteCommand> {
    if command.id != PALETTE_EXEC_CMD {
        return CommandRegistry::find(&command.id).map(|spec| PaletteCommand::Command(spec.id));
    }
    match command.params.get("kind")?.as_str()? {
        "command" => {
            let id = command.params.get("id")?.as_str()?;
            CommandRegistry::find(id).map(|spec| PaletteCommand::Command(spec.id))
        }
        "preset" => {
            let id = command.params.get("id")?.as_str()?.to_owned();
            Some(PaletteCommand::SelectUserPreset(id))
        }
        "recent_file" => {
            let idx = usize::try_from(command.params.get("index")?.as_u64()?).ok()?;
            recent_files
                .get(idx)
                .cloned()
                .map(PaletteCommand::OpenRecentFile)
        }
        "retry_ble" => {
            let name = command.params.get("name")?.as_str()?.to_owned();
            Some(PaletteCommand::RetryBluetooth(name))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::gui::workbench::LayoutStore;

    struct MenuBarTestState {
        menu: crate::gui::MenuBarViewState,
        palette: CommandPaletteState,
        presets: Vec<WorkspacePreset>,
    }

    struct PaletteTestState {
        executed: Vec<PaletteCommand>,
        palette: CommandPaletteState,
        presets: Vec<WorkspacePreset>,
        recent_connections: Vec<String>,
        recent_files: Vec<PathBuf>,
    }

    fn build_palette_harness() -> Harness<'static, PaletteTestState> {
        let store = LayoutStore::default();
        let presets = store.presets().to_vec();
        let recent_files = vec![PathBuf::from("/tmp/example.spe")];
        let recent_connections = vec!["RadiaCode-102".to_owned()];

        let mut palette = CommandPaletteState::new();
        palette.open();
        assert!(palette.is_open());

        Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1000.0, 700.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut PaletteTestState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    if let Some(cmd) = st.palette.show(
                        ui,
                        PaletteContext {
                            presets: &st.presets,
                            recent_files: &st.recent_files,
                            recent_connections: &st.recent_connections,
                            availability: AvailabilityContext {
                                has_spectrum: true,
                                has_detector: true,
                                si_mode: false,
                            },
                            keymap: &luracs_core::Keymap::new(),
                            active_is_builtin: true,
                            blocked_by_modal: false,
                        },
                    ) {
                        st.executed.push(cmd);
                    }
                },
                PaletteTestState {
                    executed: Vec::new(),
                    palette,
                    presets,
                    recent_connections,
                    recent_files,
                },
            )
    }

    #[test]
    fn command_palette_fuzzy_matches_and_selects_with_keyboard() {
        let mut harness = build_palette_harness();
        harness.run();

        // Query "cal" and assert Panel: Calibration and Preset: Calibration & QA rank at top.
        harness.state_mut().palette.set_query_for_test("cal");
        harness.run();
        assert!(
            harness.query_by_label("Panel: Calibration").is_some(),
            "CommandPalette must render Panel: Calibration row"
        );
        assert!(
            harness.query_by_label("Preset: Calibration & QA").is_some(),
            "CommandPalette must render Preset: Calibration & QA row"
        );
        let presets_clone = harness.state().presets.clone();
        let files_clone = harness.state().recent_files.clone();
        let conns_clone = harness.state().recent_connections.clone();
        let top_labels: Vec<String> = harness
            .state()
            .palette
            .matched_labels(
                &presets_clone,
                &files_clone,
                &conns_clone,
                AvailabilityContext {
                    has_spectrum: true,
                    has_detector: true,
                    si_mode: false,
                },
                true,
            )
            .into_iter()
            .take(2)
            .collect();
        assert_eq!(
            top_labels,
            vec![
                "Panel: Calibration".to_owned(),
                "Preset: Calibration & QA".to_owned()
            ]
        );

        // ArrowDown selects index 1 (Preset: Calibration & QA), Enter executes & closes.
        harness.key_press(egui::Key::ArrowDown);
        harness.step();
        harness.key_press(egui::Key::Enter);
        harness.step();
        assert!(!harness.state().palette.is_open());
        assert_eq!(
            harness.state().executed,
            vec![PaletteCommand::Command("workspace.preset.calibration")]
        );

        // Re-open, press Escape -> closes without executing anything else.
        harness.state_mut().palette.open();
        harness.run();
        assert!(harness.state().palette.is_open());
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().palette.is_open());
        assert_eq!(harness.state().executed.len(), 1);
    }

    #[test]
    fn command_registry_has_zero_silent_drops_and_respects_live_availability() {
        let store = LayoutStore::default();
        let presets = store.presets().to_vec();
        let default_keymap = luracs_core::Keymap::new();

        // Every CommandRegistry spec (except options.command_palette.open) appears in the
        // unfiltered catalog with full availability, and every entry is handled by Gui::execute_command_id.
        let full_avail = AvailabilityContext {
            has_spectrum: true,
            has_detector: true,
            si_mode: false,
        };
        let entries = build_catalog(&presets, &[], &[], full_avail, &default_keymap, true, false);
        for spec in CommandRegistry::all() {
            assert!(
                crate::app::is_command_id_handled(spec.id),
                "CommandRegistry spec {:?} must be handled in Gui::execute_command_id",
                spec.id
            );
            let in_palette = entries.iter().any(|entry| {
                palette_command_for_ref(entry.command(), &[])
                    == Some(PaletteCommand::Command(spec.id))
            });
            if spec.id == "options.command_palette.open" {
                assert!(!in_palette);
            } else {
                assert!(
                    in_palette,
                    "CommandRegistry spec {:?} must appear in CommandPalette catalog",
                    spec.id
                );
            }
        }

        let palette = CommandPaletteState::new();

        // Without a connected detector, needs_detector commands are gated out.
        let no_dev_labels = palette.matched_labels(
            &presets,
            &[],
            &[],
            AvailabilityContext {
                has_spectrum: false,
                has_detector: false,
                si_mode: false,
            },
            true,
        );
        assert!(
            !no_dev_labels
                .iter()
                .any(|label| label == "Detector: Start Acquisition"),
            "Start Acquisition must be omitted when no detector is connected"
        );
        assert!(
            no_dev_labels
                .iter()
                .any(|label| label == "Reset Active Layout"),
            "workspace.preset.reset must appear in the palette when unlocked and active preset is built-in"
        );

        // When active preset is a user preset, workspace.preset.reset is omitted.
        let user_preset_labels = palette.matched_labels(
            &presets,
            &[],
            &[],
            AvailabilityContext {
                has_spectrum: false,
                has_detector: false,
                si_mode: false,
            },
            false,
        );
        assert!(
            !user_preset_labels
                .iter()
                .any(|label| label == "Reset Active Layout"),
            "workspace.preset.reset must be omitted when active preset is a user preset"
        );

        // With a connected detector, detector commands appear.
        let with_dev_labels = palette.matched_labels(
            &presets,
            &[],
            &[],
            AvailabilityContext {
                has_spectrum: false,
                has_detector: true,
                si_mode: false,
            },
            true,
        );
        assert!(
            with_dev_labels
                .iter()
                .any(|label| label == "Detector: Start Acquisition"),
            "Start Acquisition must be available when a detector is connected"
        );
    }

    #[test]
    fn typing_in_command_palette_does_not_spawn_menu_bar_callout_or_trigger_alt_menus() {
        let store = LayoutStore::default();
        let presets = store.presets().to_vec();

        let mut palette = CommandPaletteState::new();
        palette.open();

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1000.0, 700.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut MenuBarTestState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::Panel::top("menu_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            ui.add_enabled_ui(!st.palette.is_open(), |ui| {
                                drop(crate::gui::workbench::render_menu_bar(ui, &st.menu));
                            });
                        });
                    drop(st.palette.show(
                        ui,
                        PaletteContext {
                            presets: &st.presets,
                            recent_files: &[],
                            recent_connections: &[],
                            availability: AvailabilityContext {
                                has_spectrum: true,
                                has_detector: true,
                                si_mode: false,
                            },
                            keymap: &luracs_core::Keymap::new(),
                            active_is_builtin: true,
                            blocked_by_modal: false,
                        },
                    ));
                },
                MenuBarTestState {
                    menu: crate::gui::MenuBarViewState {
                        availability: AvailabilityContext {
                            has_spectrum: true,
                            has_detector: true,
                            si_mode: false,
                        },
                        ..Default::default()
                    },
                    palette,
                    presets,
                },
            );

        harness.run();
        harness.state_mut().palette.set_query_for_test("de");
        harness.run_steps(2);

        // Only the single menu-bar "Devices" item should exist—no floating "[Devices]" callout popover over the bar!
        let devices_nodes: Vec<_> = harness.query_all_by_label("Devices").collect();
        assert_eq!(
            devices_nodes.len(),
            1,
            "typing 'de' in CommandPalette must not spawn a floating 'Devices' callout popover over the menu bar (found {} nodes)",
            devices_nodes.len()
        );

        // Pressing Alt+D while CommandPalette is open must NOT open the disabled menu bar's Devices menu.
        harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::D);
        harness.run_steps(2);
        assert!(
            harness.query_by_label("Connect USB").is_none(),
            "Alt+D while CommandPalette is open must not open the Devices dropdown menu"
        );
    }
}
