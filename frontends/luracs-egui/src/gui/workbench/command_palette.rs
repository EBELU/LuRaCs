//! Fuzzy-searchable Command Palette (`Ctrl+K` / `Cmd+K`).

use std::fmt;
use std::path::PathBuf;

use eframe::egui;
use luracs_core::command_registry::{
    AvailabilityContext, CommandCategory, CommandRegistry, CommandSpec,
};
use luracs_ui_kit::{Badge, BadgeTone, Divider, IconId, paint_icon};
use luracs_ui_theme::tokens_from_ctx;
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
    ResetActivePreset,
    Menu(MenuBarCommand),
}

#[derive(Debug, Clone)]
struct PaletteEntry {
    label: String,
    badge_label: &'static str,
    badge_tone: BadgeTone,
    shortcut: Option<String>,
    priority: u8,
    command: PaletteCommand,
}

/// Contextual inputs required to render [`CommandPaletteState`].
#[derive(Debug, Clone, Copy)]
pub struct PaletteContext<'a> {
    pub presets: &'a [WorkspacePreset],
    pub recent_files: &'a [PathBuf],
    pub recent_connections: &'a [String],
    pub availability: AvailabilityContext,
    pub keymap: &'a luracs_core::Keymap,
    pub active_is_builtin: bool,
    pub blocked_by_modal: bool,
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
        );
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
        input: PaletteContext<'_>,
    ) -> Option<PaletteCommand> {
        if !self.open {
            return None;
        }

        let blocked_by_modal = input.blocked_by_modal;
        let entries = build_catalog(
            input.presets,
            input.recent_files,
            input.recent_connections,
            input.availability,
            input.keymap,
            input.active_is_builtin,
        );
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

        let tokens = tokens_from_ctx(ctx);
        let floating_cr = egui::CornerRadius::same(
            tokens
                .shape
                .floating_radius
                .round()
                .clamp(0.0, 255.0) as u8,
        );
        let control_cr = egui::CornerRadius::same(
            tokens
                .shape
                .control_radius
                .round()
                .clamp(0.0, 255.0) as u8,
        );

        let card_resp = egui::Area::new(egui::Id::unique("command_palette_card"))
            .order(egui::Order::Foreground)
            .fixed_pos(card_pos)
            .interactable(true)
            .show(ctx, |ui| {
                let frame = egui::Frame::NONE
                    .fill(tokens.colors.surface.panel)
                    .stroke(egui::Stroke::new(
                        tokens.shape.stroke_width,
                        tokens.colors.line.border,
                    ))
                    .corner_radius(floating_cr)
                    .inner_margin(egui::Margin::same(12));
                frame.show(ui, |ui| {
                    ui.set_width(card_width - 24.0);
                    ui.add_enabled_ui(!blocked_by_modal, |ui| {
                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                            paint_icon(
                                ui.painter(),
                                icon_rect,
                                IconId::Search,
                                tokens.colors.text.muted,
                            );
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
                        Divider::horizontal().show(ui);
                        ui.add_space(4.0);

                        if matched.is_empty() {
                            ui.label(
                                egui::RichText::new("No matching commands.")
                                    .color(tokens.colors.text.muted)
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
                                    let row_height = (ui
                                        .text_style_height(&egui::TextStyle::Body)
                                        .max(tokens.typography.body)
                                        + 12.0)
                                        .max(ui.spacing().interact_size.y)
                                        .max(26.0);
                                    let pad_x = tokens.size.pad_md;
                                    for (idx, entry) in matched.iter().enumerate() {
                                        let selected = idx == self.selected_index;
                                        let (row_rect, row_resp) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), row_height),
                                            egui::Sense::click(),
                                        );
                                        row_resp.widget_info(|| {
                                            egui::WidgetInfo::labeled(
                                                egui::Role::Button,
                                                ui.is_enabled(),
                                                &entry.label,
                                            )
                                        });
                                        if ui.is_rect_visible(row_rect) {
                                            if selected {
                                                ui.painter().rect_filled(
                                                    row_rect,
                                                    control_cr,
                                                    tokens.colors.accent.selected,
                                                );
                                            } else if row_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    row_rect,
                                                    control_cr,
                                                    tokens.colors.state.hover,
                                                );
                                            }
                                            let text_color = tokens.colors.text.primary;
                                            let content_rect =
                                                row_rect.shrink2(egui::vec2(pad_x, 0.0));
                                            let mut row_ui = ui.new_child(
                                                egui::UiBuilder::new()
                                                    .max_rect(content_rect)
                                                    .layout(egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    )),
                                            );
                                            row_ui.spacing_mut().item_spacing.x =
                                                tokens.size.gap_sm;
                                            Badge::new(entry.badge_label)
                                                .tone(entry.badge_tone)
                                                .show(&mut row_ui);
                                            if let Some(shortcut) = entry.shortcut.as_deref() {
                                                row_ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(shortcut)
                                                            .small()
                                                            .monospace()
                                                            .color(tokens.colors.text.muted),
                                                    )
                                                    .selectable(false),
                                                );
                                            }
                                            row_ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&entry.label)
                                                                .color(text_color),
                                                        )
                                                        .selectable(false)
                                                        .truncate(),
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
                        Divider::horizontal().show(ui);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Up/Down: select   Enter: run   Esc: close")
                                    .small()
                                    .color(tokens.colors.text.muted),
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

pub(crate) fn map_command_spec(spec: &CommandSpec, si_mode: bool) -> Option<PaletteCommand> {
    let cmd = match spec.id {
        // File
        "file.import" => PaletteCommand::Menu(MenuBarCommand::Import),
        "file.data_library.open" => PaletteCommand::Menu(MenuBarCommand::OpenDataLibrary),
        "file.data_library.export" => PaletteCommand::Menu(MenuBarCommand::ExportDataLibrary),
        "file.data_library.import" => PaletteCommand::Menu(MenuBarCommand::ImportDataLibrary),
        "file.location.show" => PaletteCommand::Menu(MenuBarCommand::ShowFileLocation),
        "file.drivers.import" => PaletteCommand::Menu(MenuBarCommand::ImportDrivers),
        "file.drivers.open" => PaletteCommand::Menu(MenuBarCommand::OpenDrivers),
        "file.recent.clear" => PaletteCommand::Menu(MenuBarCommand::ClearRecentFiles),
        "file.exit" => PaletteCommand::Menu(MenuBarCommand::Exit),
        // View
        "view.map.move_current" => PaletteCommand::Menu(MenuBarCommand::MapMoveToCurrent),
        "view.map.move_start" => PaletteCommand::Menu(MenuBarCommand::MapMoveToStart),
        "view.map.move_end" => PaletteCommand::Menu(MenuBarCommand::MapMoveToEnd),
        "view.spectrum.tabbed" => PaletteCommand::Menu(MenuBarCommand::SetSpectrumTabbed(true)),
        "view.spectrum.combined" => PaletteCommand::Menu(MenuBarCommand::SetSpectrumTabbed(false)),
        // Detector
        "detector.acquisition.start" => PaletteCommand::Menu(MenuBarCommand::StartAcquisition),
        "detector.acquisition.stop" => PaletteCommand::Menu(MenuBarCommand::StopAcquisition),
        "detector.reset_all" => PaletteCommand::Menu(MenuBarCommand::ResetAllSpectra),
        "detector.disconnect_all" => PaletteCommand::Menu(MenuBarCommand::DisconnectAll),
        // Devices
        "devices.usb.open" => PaletteCommand::Menu(MenuBarCommand::OpenUsb),
        "devices.ble.open" => PaletteCommand::Menu(MenuBarCommand::OpenBluetooth),
        "devices.network.open" => PaletteCommand::Menu(MenuBarCommand::OpenNetwork),
        "devices.serial_gps.open" => PaletteCommand::Menu(MenuBarCommand::OpenSerialGps),
        // Gamma Tools
        "gamma.calibration.open" => PaletteCommand::Menu(MenuBarCommand::OpenCalibration),
        "gamma.resolution.open" => PaletteCommand::Menu(MenuBarCommand::OpenResolution),
        "gamma.efficiency.open" => PaletteCommand::Menu(MenuBarCommand::OpenEfficiency),
        "gamma.deconvolution.open" => PaletteCommand::Menu(MenuBarCommand::OpenDeconvolution),
        "gamma.peak_features.open" => PaletteCommand::Menu(MenuBarCommand::OpenPeakFeatures),
        // Tools
        "tools.calc_roi.add" => PaletteCommand::Menu(MenuBarCommand::AddCalcRoi),
        // Panels
        "panel.spectrum.focus" => PaletteCommand::FocusPanel(PanelId::Spectrum),
        "panel.spectrogram.focus" => PaletteCommand::FocusPanel(PanelId::Spectrogram),
        "panel.map.focus" => PaletteCommand::FocusPanel(PanelId::Map),
        "panel.measure.focus" => PaletteCommand::FocusPanel(PanelId::Measure),
        "panel.isotopics.focus" => PaletteCommand::FocusPanel(PanelId::Isotopics),
        "panel.derivatives.focus" => PaletteCommand::FocusPanel(PanelId::SpectrumDerivatives),
        "panel.spectrum_rois.focus" => PaletteCommand::FocusPanel(PanelId::SpectrumRois),
        "panel.spectrogram_rois.focus" => PaletteCommand::FocusPanel(PanelId::SpectrogramRois),
        "panel.spectrum_info.focus" => PaletteCommand::FocusPanel(PanelId::SpectrumInfo),
        "panel.data_library.focus" => PaletteCommand::FocusPanel(PanelId::DataLibrary),
        "panel.calibration.focus" => PaletteCommand::FocusPanel(PanelId::Calibration),
        "panel.resolution.focus" => PaletteCommand::FocusPanel(PanelId::Resolution),
        "panel.efficiency.focus" => PaletteCommand::FocusPanel(PanelId::Efficiency),
        "panel.deconvolution.focus" => PaletteCommand::FocusPanel(PanelId::Deconvolution),
        "panel.peak_features.focus" => PaletteCommand::FocusPanel(PanelId::PeakFeatures),
        "panel.real_time.focus" => PaletteCommand::FocusPanel(PanelId::RealTimeValues),
        "panel.detectors.focus" => PaletteCommand::FocusPanel(PanelId::Detectors),
        "panel.console.focus" => PaletteCommand::FocusPanel(PanelId::Console),
        "panel.system_log.focus" => PaletteCommand::FocusPanel(PanelId::SystemLog),
        "panel.inspector.focus" => PaletteCommand::FocusPanel(PanelId::Inspector),
        // Workspace presets
        "workspace.preset.analysis" => PaletteCommand::SelectPreset("analysis".to_owned()),
        "workspace.preset.survey" => PaletteCommand::SelectPreset("survey".to_owned()),
        "workspace.preset.calibration" => PaletteCommand::SelectPreset("calibration".to_owned()),
        "workspace.preset.measure" => PaletteCommand::SelectPreset("measure".to_owned()),
        "workspace.preset.reset" => PaletteCommand::ResetActivePreset,
        // Options
        "options.settings.open" => PaletteCommand::Menu(MenuBarCommand::OpenSettings),
        "options.si_mode.toggle" => PaletteCommand::Menu(MenuBarCommand::ToggleSiMode(!si_mode)),
        // Intentionally omitted inside the palette itself (it is already open).
        "options.command_palette.open" => return None,
        // Help
        "help.documentation.open" => PaletteCommand::Menu(MenuBarCommand::OpenDocumentation),
        "help.bibliography.open" => PaletteCommand::Menu(MenuBarCommand::OpenBibliography),
        "help.about.show" => PaletteCommand::Menu(MenuBarCommand::ShowAbout),
        other => {
            debug_assert!(
                false,
                "unmapped CommandRegistry spec id in CommandPalette: {other}"
            );
            return None;
        }
    };
    Some(cmd)
}

fn build_catalog(
    presets: &[WorkspacePreset],
    recent_files: &[PathBuf],
    recent_connections: &[String],
    availability: AvailabilityContext,
    keymap: &luracs_core::Keymap,
    active_is_builtin: bool,
) -> Vec<PaletteEntry> {
    let si_mode = availability.si_mode;
    let mut entries = Vec::with_capacity(
        CommandRegistry::all().len() + presets.len() + recent_files.len() + recent_connections.len(),
    );

    // 1. Canonical static catalog from CommandRegistry, filtered by live AvailabilityContext.
    for spec in CommandRegistry::all() {
        if spec.id == "workspace.preset.reset" && !active_is_builtin {
            continue;
        }
        if !CommandRegistry::is_enabled(spec, &availability) {
            continue;
        }
        let Some(command) = map_command_spec(spec, si_mode) else {
            continue;
        };
        let (label, badge_label, badge_tone, priority) = match spec.category {
            CommandCategory::Panel => {
                (format!("Panel: {}", spec.label), "Panel", BadgeTone::Accent, 0)
            }
            CommandCategory::Workspace => {
                (spec.label.to_owned(), "Preset", BadgeTone::Success, 1)
            }
            _ => {
                let text = if spec.id == "options.si_mode.toggle" {
                    if si_mode {
                        "Options: Exit SI Mode".to_owned()
                    } else {
                        "Options: Enter SI Mode".to_owned()
                    }
                } else {
                    format!("{}: {}", spec.category.label(), spec.label)
                };
                (text, "Menu", BadgeTone::Neutral, 2)
            }
        };
        entries.push(PaletteEntry {
            label,
            badge_label,
            badge_tone,
            shortcut: keymap.effective_label(spec.id, cfg!(target_os = "macos")),
            priority,
            command,
        });
    }

    // 2. Dynamic user-created workspace presets (omitted in locked SI Mode).
    if !si_mode {
        for preset in presets.iter().filter(|p| !p.locked && !p.built_in) {
            entries.push(PaletteEntry {
                label: format!("Preset: {}", preset.name),
                badge_label: "Preset",
                badge_tone: BadgeTone::Success,
                shortcut: None,
                priority: 1,
                command: PaletteCommand::SelectPreset(preset.id.clone()),
            });
        }
    }

    // 3. Dynamic recent files & recent BLE connections.
    for path in recent_files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        entries.push(PaletteEntry {
            label: format!("File: Open Recent - {name}"),
            badge_label: "Menu",
            badge_tone: BadgeTone::Neutral,
            shortcut: None,
            priority: 2,
            command: PaletteCommand::Menu(MenuBarCommand::OpenRecentFile(path.clone())),
        });
    }
    for name in recent_connections {
        entries.push(PaletteEntry {
            label: format!("Devices: Retry Bluetooth - {name}"),
            badge_label: "Menu",
            badge_tone: BadgeTone::Neutral,
            shortcut: None,
            priority: 2,
            command: PaletteCommand::Menu(MenuBarCommand::RetryBluetooth(name.clone())),
        });
    }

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
                State {
                    palette,
                    presets,
                    recent_files,
                    recent_connections,
                    executed: Vec::new(),
                },
            );

        harness.run();

        // Craft semantic Badges render in visible palette rows ("Menu" at top of unfiltered list).
        use egui_kittest::kittest::Queryable;
        assert!(
            harness.query_all_by_label("Menu").next().is_some(),
            "CommandPalette must render Craft Badge labels for Menu entries"
        );

        // Query "cal" and assert Panel: Calibration and Preset: Calibration & QA rank at top.
        harness.state_mut().palette.set_query_for_test("cal");
        harness.run();
        assert!(
            harness.query_all_by_label("Panel").next().is_some(),
            "CommandPalette must render Craft Badge labels for Panel entries"
        );
        assert!(
            harness.query_all_by_label("Preset").next().is_some(),
            "CommandPalette must render Craft Badge labels for Preset entries"
        );
        let presets_clone = harness.state().presets.clone();
        let files_clone = harness.state().recent_files.clone();
        let conns_clone = harness.state().recent_connections.clone();
        let top_labels: Vec<String> = harness
            .state_mut()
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

    #[test]
    fn command_registry_has_zero_silent_drops_and_respects_live_availability() {
        for spec in CommandRegistry::all() {
            if spec.id == "options.command_palette.open" {
                assert!(map_command_spec(spec, false).is_none());
            } else {
                assert!(
                    map_command_spec(spec, false).is_some(),
                    "CommandRegistry spec {:?} must be explicitly mapped in CommandPalette",
                    spec.id
                );
            }
        }

        let store = LayoutStore::default();
        let presets = store.presets().to_vec();
        let mut palette = CommandPaletteState::new();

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
                .any(|l| l == "Detector: Start Acquisition"),
            "Start Acquisition must be omitted when no detector is connected"
        );
        assert!(
            no_dev_labels.iter().any(|l| l == "Reset Active Layout"),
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
            !user_preset_labels.iter().any(|l| l == "Reset Active Layout"),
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
                .any(|l| l == "Detector: Start Acquisition"),
            "Start Acquisition must be available when a detector is connected"
        );
    }
}
