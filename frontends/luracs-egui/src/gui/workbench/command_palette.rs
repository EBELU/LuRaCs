//! Fuzzy-searchable Command Palette (`Ctrl+K` / `Cmd+K`).

use std::fmt;
use std::path::PathBuf;

use eframe::egui;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use super::{PanelId, WorkspacePreset};
use crate::gui::MenuBarCommand;

const PALETTE_MAX_WIDTH: f32 = 560.0;
const PALETTE_MAX_RESULTS_HEIGHT: f32 = 340.0;
const BACKDROP_ALPHA: u8 = 120;

/// Action emitted when the user selects an item in [`CommandPaletteState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteCommand {
    FocusPanel(PanelId),
    SelectPreset(String),
    Menu(MenuBarCommand),
}

#[derive(Debug, Clone)]
struct PaletteEntry {
    label: String,
    badge: &'static str,
    priority: u8,
    command: PaletteCommand,
}

/// Runtime state for the centered `Ctrl+K` / `Cmd+K` Command Palette overlay.
pub struct CommandPaletteState {
    open: bool,
    query: String,
    selected_index: usize,
    just_opened: bool,
    matcher: Matcher,
}

impl fmt::Debug for CommandPaletteState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandPaletteState")
            .field("open", &self.open)
            .field("query", &self.query)
            .field("selected_index", &self.selected_index)
            .field("just_opened", &self.just_opened)
            .finish_non_exhaustive()
    }
}

impl Default for CommandPaletteState {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandPaletteState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            open: false,
            query: String::new(),
            selected_index: 0,
            just_opened: false,
            matcher: Matcher::new(Config::DEFAULT),
        }
    }

    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected_index = 0;
        self.just_opened = true;
    }

    pub const fn close(&mut self) {
        self.open = false;
        self.just_opened = false;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub(crate) fn set_query_for_test(&mut self, query: &str) {
        self.query = query.to_owned();
        self.selected_index = 0;
    }

    #[cfg(test)]
    pub(crate) fn matched_labels(
        &mut self,
        presets: &[WorkspacePreset],
        recent_files: &[PathBuf],
        recent_connections: &[String],
        si_mode: bool,
    ) -> Vec<String> {
        let entries = build_catalog(presets, recent_files, recent_connections, si_mode);
        self.rank_entries(entries)
            .into_iter()
            .map(|e| e.label)
            .collect()
    }

    /// Renders the command palette overlay when open and returns the selected
    /// [`PaletteCommand`] if the user activated an entry this frame.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        presets: &[WorkspacePreset],
        recent_files: &[PathBuf],
        recent_connections: &[String],
        si_mode: bool,
        blocked_by_modal: bool,
    ) -> Option<PaletteCommand> {
        if !self.open {
            return None;
        }

        let entries = build_catalog(presets, recent_files, recent_connections, si_mode);
        let matched = self.rank_entries(entries);
        if matched.is_empty() {
            self.selected_index = 0;
        } else {
            self.selected_index = self.selected_index.min(matched.len() - 1);
        }

        // Keyboard navigation & dismissal before TextEdit consumes keys
        // (skipped while a foreground root ModalShell is open above the palette).
        let mut selection_changed = false;
        if !blocked_by_modal {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.close();
                return None;
            }
            let prev_selected = self.selected_index;
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
                && !matched.is_empty()
            {
                self.selected_index = (self.selected_index + 1) % matched.len();
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
                && !matched.is_empty()
            {
                self.selected_index = if self.selected_index == 0 {
                    matched.len() - 1
                } else {
                    self.selected_index - 1
                };
            }
            selection_changed = self.selected_index != prev_selected;
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                if let Some(entry) = matched.get(self.selected_index) {
                    let cmd = entry.command.clone();
                    self.close();
                    return Some(cmd);
                }
                return None;
            }
        }

        let viewport_rect = ctx.input(egui::InputState::viewport_rect);
        let mut close_requested = false;
        let mut activated: Option<PaletteCommand> = None;

        // 1. Dimmed backdrop covering the full viewport (clicking outside closes).
        let mut backdrop_interacted = false;
        let backdrop_resp = egui::Area::new(egui::Id::unique("command_palette_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(viewport_rect.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(viewport_rect.size(), egui::Sense::click_and_drag());
                backdrop_interacted = resp.clicked()
                    || resp.drag_started()
                    || resp.is_pointer_button_down_on();
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_black_alpha(BACKDROP_ALPHA),
                );
                if !blocked_by_modal && resp.clicked() {
                    close_requested = true;
                }
            });
        backdrop_interacted |= backdrop_resp.response.clicked()
            || backdrop_resp.response.drag_started()
            || backdrop_resp.response.is_pointer_button_down_on();

        // 2. Centered foreground palette card.
        let card_width = (viewport_rect.width() - 48.0).clamp(260.0, PALETTE_MAX_WIDTH);
        let top_y = viewport_rect.min.y + (viewport_rect.height() * 0.12).clamp(24.0, 96.0);
        let card_pos = egui::pos2(card_width.mul_add(-0.5, viewport_rect.center().x), top_y);

        let card_resp = egui::Area::new(egui::Id::unique("command_palette_card"))
            .order(egui::Order::Foreground)
            .fixed_pos(card_pos)
            .interactable(true)
            .show(ctx, |ui| {
                let frame = egui::Frame::window(ui.style())
                    .inner_margin(egui::Margin::same(12))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(110),
                    });
                frame.show(ui, |ui| {
                    ui.set_width(card_width - 24.0);
                    ui.add_enabled_ui(!blocked_by_modal, |ui| {
                        ui.horizontal(|ui| {
                            let edit_id = egui::Id::unique("command_palette_search_input");
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.query)
                                    .id(edit_id)
                                    .desired_width(ui.available_width())
                                    .hint_text("Type a panel, preset, or command..."),
                            );
                            if self.just_opened && !blocked_by_modal {
                                resp.request_focus();
                                self.just_opened = false;
                            }
                            if resp.changed() {
                                self.selected_index = 0;
                            }
                        });

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);

                        if matched.is_empty() {
                            ui.label(
                                egui::RichText::new("No matching commands.")
                                    .weak()
                                    .italics(),
                            );
                        } else {
                            let pointer_moved =
                                ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
                            egui::ScrollArea::vertical()
                                .id_salt("command_palette_results_scroll")
                                .max_height(PALETTE_MAX_RESULTS_HEIGHT)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    let row_height = ui.spacing().interact_size.y;
                                    let pad_x = ui.spacing().button_padding.x;
                                    for (idx, entry) in matched.iter().enumerate() {
                                        let selected = idx == self.selected_index;
                                        let (row_rect, row_resp) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), row_height),
                                            egui::Sense::click(),
                                        );
                                        if ui.is_rect_visible(row_rect) {
                                            let visuals = ui
                                                .style()
                                                .interact_selectable(&row_resp, selected);
                                            if selected || row_resp.hovered() {
                                                ui.painter().rect(
                                                    row_rect,
                                                    visuals.corner_radius,
                                                    visuals.bg_fill,
                                                    visuals.bg_stroke,
                                                    egui::StrokeKind::Inside,
                                                );
                                            }
                                            let content_rect =
                                                row_rect.shrink2(egui::vec2(pad_x, 0.0));
                                            let mut row_ui = ui.new_child(
                                                egui::UiBuilder::new()
                                                    .max_rect(content_rect)
                                                    .layout(egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    )),
                                            );
                                            row_ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&entry.label)
                                                        .color(visuals.text_color()),
                                                )
                                                .selectable(false)
                                                .truncate(),
                                            );
                                            row_ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(entry.badge)
                                                                .small()
                                                                .weak(),
                                                        )
                                                        .selectable(false),
                                                    );
                                                },
                                            );
                                        }
                                        if selected && selection_changed {
                                            row_resp.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if row_resp.hovered() && pointer_moved {
                                            self.selected_index = idx;
                                        }
                                        if row_resp.clicked() {
                                            activated = Some(entry.command.clone());
                                        }
                                    }
                                });
                        }

                        ui.add_space(6.0);
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Up/Down: select   Enter: run   Esc: close")
                                    .small()
                                    .weak(),
                            );
                        });
                    });
                });
            });

        // Keep the palette card above its backdrop in Order::Foreground even on drag/click.
        if backdrop_interacted || ctx.top_layer_id() == Some(backdrop_resp.response.layer_id) {
            ctx.move_to_top(card_resp.response.layer_id);
        }

        if let Some(cmd) = activated {
            self.close();
            return Some(cmd);
        }
        if close_requested {
            self.close();
        }
        None
    }

    fn rank_entries(&mut self, entries: Vec<PaletteEntry>) -> Vec<PaletteEntry> {
        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            return entries;
        }
        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, u8, usize, PaletteEntry)> = entries
            .into_iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let haystack = Utf32Str::new(&entry.label, &mut buf);
                pattern
                    .score(haystack, &mut self.matcher)
                    .map(|score| (score, entry.priority, idx, entry))
            })
            .collect();

        // Higher score first; tie-break by category priority (Panel < Preset < Menu)
        // then original catalog order.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
        scored.into_iter().map(|(_, _, _, e)| e).collect()
    }
}

fn build_catalog(
    presets: &[WorkspacePreset],
    recent_files: &[PathBuf],
    recent_connections: &[String],
    si_mode: bool,
) -> Vec<PaletteEntry> {
    let mut entries = Vec::with_capacity(
        PanelId::ALL.len() + presets.len() + 35 + recent_files.len() + recent_connections.len(),
    );

    // 1. Dockable panels (in locked SI Mode, only Measure is available).
    for panel in PanelId::ALL {
        if si_mode && panel != PanelId::Measure {
            continue;
        }
        entries.push(PaletteEntry {
            label: format!("Panel: {}", panel.title()),
            badge: "[Panel]",
            priority: 0,
            command: PaletteCommand::FocusPanel(panel),
        });
    }

    // 2. Unlocked workspace presets (omitted in locked SI Mode so exiting always
    //    routes through "Options: Exit SI Mode" and its confirmation modal).
    if !si_mode {
        for preset in presets.iter().filter(|p| !p.locked) {
            entries.push(PaletteEntry {
                label: format!("Preset: {}", preset.name),
                badge: "[Preset]",
                priority: 1,
                command: PaletteCommand::SelectPreset(preset.id.clone()),
            });
        }
    }

    // 3. All MenuBarCommand actions.
    let mut push_menu = |label: String, command: MenuBarCommand| {
        entries.push(PaletteEntry {
            label,
            badge: "[Menu]",
            priority: 2,
            command: PaletteCommand::Menu(command),
        });
    };

    push_menu("File: Import".to_owned(), MenuBarCommand::Import);
    for path in recent_files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        push_menu(
            format!("File: Open Recent - {name}"),
            MenuBarCommand::OpenRecentFile(path.clone()),
        );
    }
    push_menu(
        "File: Clear Recent Files".to_owned(),
        MenuBarCommand::ClearRecentFiles,
    );
    push_menu(
        "File: Data Library".to_owned(),
        MenuBarCommand::OpenDataLibrary,
    );
    push_menu(
        "File: Export Data Library".to_owned(),
        MenuBarCommand::ExportDataLibrary,
    );
    push_menu(
        "File: Import Data Library".to_owned(),
        MenuBarCommand::ImportDataLibrary,
    );
    push_menu(
        "File: Show File Location".to_owned(),
        MenuBarCommand::ShowFileLocation,
    );
    push_menu(
        "File: Import Drivers".to_owned(),
        MenuBarCommand::ImportDrivers,
    );
    push_menu("File: Drivers".to_owned(), MenuBarCommand::OpenDrivers);
    push_menu("File: Exit".to_owned(), MenuBarCommand::Exit);

    push_menu(
        "View: Map - Move to Current Location".to_owned(),
        MenuBarCommand::MapMoveToCurrent,
    );
    push_menu(
        "View: Map - Move to Track Start".to_owned(),
        MenuBarCommand::MapMoveToStart,
    );
    push_menu(
        "View: Map - Move to Track End".to_owned(),
        MenuBarCommand::MapMoveToEnd,
    );

    push_menu(
        "Detector: Start Acquisition".to_owned(),
        MenuBarCommand::StartAcquisition,
    );
    push_menu(
        "Detector: Stop Acquisition".to_owned(),
        MenuBarCommand::StopAcquisition,
    );
    push_menu(
        "Detector: Reset All Spectra".to_owned(),
        MenuBarCommand::ResetAllSpectra,
    );
    push_menu(
        "Detector: Disconnect All".to_owned(),
        MenuBarCommand::DisconnectAll,
    );

    push_menu(
        "Devices: Connect Bluetooth".to_owned(),
        MenuBarCommand::OpenBluetooth,
    );
    for name in recent_connections {
        push_menu(
            format!("Devices: Retry Bluetooth - {name}"),
            MenuBarCommand::RetryBluetooth(name.clone()),
        );
    }
    push_menu("Devices: Connect USB".to_owned(), MenuBarCommand::OpenUsb);
    push_menu(
        "Devices: Connect Network".to_owned(),
        MenuBarCommand::OpenNetwork,
    );
    push_menu(
        "Devices: Connect Serial GPS".to_owned(),
        MenuBarCommand::OpenSerialGps,
    );

    push_menu(
        "Gamma Tools: Calibration".to_owned(),
        MenuBarCommand::OpenCalibration,
    );
    push_menu(
        "Gamma Tools: Deconvolution".to_owned(),
        MenuBarCommand::OpenDeconvolution,
    );
    push_menu(
        "Gamma Tools: Efficiency".to_owned(),
        MenuBarCommand::OpenEfficiency,
    );
    push_menu(
        "Gamma Tools: Peak Features".to_owned(),
        MenuBarCommand::OpenPeakFeatures,
    );
    push_menu(
        "Gamma Tools: Resolution".to_owned(),
        MenuBarCommand::OpenResolution,
    );

    push_menu(
        "Tools: Add Calc ROI".to_owned(),
        MenuBarCommand::AddCalcRoi,
    );

    push_menu(
        "Options: Settings".to_owned(),
        MenuBarCommand::OpenSettings,
    );
    push_menu(
        if si_mode {
            "Options: Exit SI Mode".to_owned()
        } else {
            "Options: Enter SI Mode".to_owned()
        },
        MenuBarCommand::ToggleSiMode(!si_mode),
    );
    push_menu(
        "Options: Combined Spectrum View".to_owned(),
        MenuBarCommand::SetSpectrumTabbed(false),
    );
    push_menu(
        "Options: Tabbed Spectrum View".to_owned(),
        MenuBarCommand::SetSpectrumTabbed(true),
    );

    push_menu(
        "Help: Documentation".to_owned(),
        MenuBarCommand::OpenDocumentation,
    );
    push_menu(
        "Help: Bibliography".to_owned(),
        MenuBarCommand::OpenBibliography,
    );
    push_menu("Help: About".to_owned(), MenuBarCommand::ShowAbout);

    entries
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;

    use super::*;
    use crate::gui::workbench::LayoutStore;

    #[test]
    fn command_palette_fuzzy_matches_and_selects_with_keyboard() {
        let store = LayoutStore::default();
        let presets = store.presets().to_vec();
        let recent_files = vec![PathBuf::from("/tmp/example.spe")];
        let recent_connections = vec!["RadiaCode-102".to_owned()];

        struct State {
            palette: CommandPaletteState,
            presets: Vec<WorkspacePreset>,
            recent_files: Vec<PathBuf>,
            recent_connections: Vec<String>,
            executed: Vec<PaletteCommand>,
        }

        let mut palette = CommandPaletteState::new();
        palette.open();
        assert!(palette.is_open());

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1000.0, 700.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    if let Some(cmd) = st.palette.show(
                        ui.ctx(),
                        &st.presets,
                        &st.recent_files,
                        &st.recent_connections,
                        false,
                        false,
                    ) {
                        st.executed.push(cmd);
                    }
                },
                State {
                    palette,
                    presets,
                    recent_files,
                    recent_connections,
                    executed: Vec::new(),
                },
            );

        harness.run();

        // Query "cal" and assert Panel: Calibration and Preset: Calibration & QA rank at top.
        harness.state_mut().palette.set_query_for_test("cal");
        let presets_clone = harness.state().presets.clone();
        let files_clone = harness.state().recent_files.clone();
        let conns_clone = harness.state().recent_connections.clone();
        let top_labels: Vec<String> = harness
            .state_mut()
            .palette
            .matched_labels(&presets_clone, &files_clone, &conns_clone, false)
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
            vec![PaletteCommand::SelectPreset("calibration".to_owned())]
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
}
