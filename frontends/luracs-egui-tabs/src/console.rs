//! Console bottom tab: interactive script-engine REPL with history,
//! Tab autocomplete, and output log.

use std::collections::VecDeque;

use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use luracs_core::AppCore;
use luracs_headless::ScriptEngine;

use luracs_egui_kit::GuiActionQueue;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};

const MAX_HISTORY: usize = 200;

/// Interactive console tab providing a REPL over [`ScriptEngine`] with command
/// history and `Tab` completion.
pub struct ConsoleTab {
    caret: usize,
    engine: ScriptEngine,
    /// Outbound UI actions and core commands produced by executed console commands.
    pub gui_actions: GuiActionQueue,
    history: VecDeque<String>,
    history_idx: usize,
    input: String,
    output: Vec<String>,
}

impl std::fmt::Debug for ConsoleTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleTab")
            .field("caret", &self.caret)
            .field("history", &self.history)
            .field("history_idx", &self.history_idx)
            .field("input", &self.input)
            .field("output", &self.output)
            .finish_non_exhaustive()
    }
}

impl ConsoleTab {
    fn execute(&mut self, core: &AppCore, cmd: &str) -> bool {
        if self.history.len() == MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(cmd.to_owned());
        self.history_idx = self.history.len();
        self.output.push(format!("> {cmd}"));

        let result = self.engine.eval(cmd, core);
        if result.clear_requested {
            self.output.clear();
        }
        self.output.extend(result.lines);
        for app_cmd in result.commands {
            self.gui_actions.push_cmd(app_cmd);
        }
        result.exit_requested
    }

    fn handle_history_navigation(&mut self, ui: &egui::Ui, cmd_id: egui::Id) {
        let was_focused = craft_ui_contract::runtime::focus::is_focused(ui.ctx(), cmd_id);
        if !was_focused || self.history.is_empty() {
            return;
        }
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
            self.history_idx = self.history_idx.saturating_sub(1);
            if let Some(cmd) = self.history.get(self.history_idx) {
                self.input = cmd.clone();
                self.caret = self.input.len();
            }
        } else if ui
            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
        {
            let len = self.history.len();
            self.history_idx = self.history_idx.saturating_add(1).min(len);
            self.input = self
                .history
                .get(self.history_idx)
                .cloned()
                .unwrap_or_default();
            self.caret = self.input.len();
        }
    }

    fn handle_tab_completion(&mut self, core: &AppCore) {
        let matches = self.engine.complete(&self.input, core);
        if let [single] = matches.as_slice() {
            self.input = format!("{single} ");
            self.caret = self.input.len();
        } else if matches.len() > 1 {
            let lcp = longest_common_prefix(&matches);
            if lcp.len() > self.input.len() {
                self.input = lcp;
                self.caret = self.input.len();
            }
            self.output.push(matches.join("  "));
        }
    }

    /// Creates a new console tab initialized with the welcome banner and GUI
    /// script engine.
    #[must_use]
    pub fn new() -> Self {
        Self {
            caret: 0,
            engine: ScriptEngine::gui_console(),
            gui_actions: GuiActionQueue::new(),
            history: VecDeque::with_capacity(MAX_HISTORY),
            history_idx: 0,
            input: String::new(),
            output: vec!["LuRaCs Console — type 'help' for available commands.".to_owned()],
        }
    }

    /// Appends a single output line to the console log buffer.
    pub fn push_output<S: Into<String>>(&mut self, line: S) {
        self.output.push(line.into());
    }

    /// Renders the scrollable console output log and command input strip.
    pub fn render(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        let mut submitted: Option<String> = None;
        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let input_h = metrics.row_h + metrics.gap.y;
        let state_cell = std::cell::RefCell::new((&mut *self, &mut submitted));
        let pad_x = crate::f32_to_i8_clamped(tokens.size.pad_sm);

        Split::vertical("console_tab_split")
            .gap(0.0)
            .pane(SizeSpec::Fill { min: 40.0 }, ScrollMode::None, |pane_ui| {
                let (tab, _) = &*state_cell.borrow();
                egui::Frame::NONE
                    .fill(tokens.colors.surface.field)
                    .inner_margin(egui::Margin::same(pad_x))
                    .show(pane_ui, |inner_ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("console_output_scroll")
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(inner_ui, |scroll_ui| {
                                for line in &tab.output {
                                    scroll_ui.monospace(line);
                                }
                            });
                    });
            })
            .pane(
                SizeSpec::Fixed(input_h + 10.0),
                ScrollMode::None,
                |pane_ui| {
                    let (tab, submitted_ref) = &mut *state_cell.borrow_mut();
                    if let Some(cmd) = tab.render_input_row(pane_ui, core, pad_x) {
                        **submitted_ref = Some(cmd);
                    }
                },
            )
            .show(ui);

        if let Some(cmd) = submitted {
            let exit_requested = self.execute(core, &cmd);
            if exit_requested {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn render_input_row(&mut self, ui: &mut egui::Ui, core: &AppCore, pad_x: i8) -> Option<String> {
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        let mut enter_clicked = false;
        let mut enter_pressed = false;
        let cmd_id = ui.make_persistent_id("console_command_input");

        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(pad_x, 3))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if Button::new("Enter")
                        .variant(Variant::PRIMARY)
                        .show(ui)
                        .clicked()
                    {
                        enter_clicked = true;
                    }

                    self.handle_history_navigation(ui, cmd_id);

                    let edit = TextField::new("Command", Bind::bound(&mut self.input))
                        .id(cmd_id)
                        .placeholder("Enter command…")
                        .mono()
                        .submits()
                        .tab_reports()
                        .caret(Bind::bound(&mut self.caret))
                        .sizing(Sizing::FillWidth)
                        .show(ui);
                    let resp = &edit.response;

                    if edit.tab == Some(true) {
                        self.handle_tab_completion(core);
                    }

                    enter_pressed = edit.submitted
                        || (resp.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                });
            });

        if (enter_clicked || enter_pressed) && !self.input.trim().is_empty() {
            let cmd = self.input.trim().to_owned();
            self.input.clear();
            self.caret = 0;
            ui.ctx().memory_mut(|mem| mem.request_focus(cmd_id));
            return Some(cmd);
        }
        None
    }
}

impl Default for ConsoleTab {
    fn default() -> Self {
        Self::new()
    }
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut len = first.len();
    for item in items.get(1..).unwrap_or_default() {
        len = len.min(
            first
                .chars()
                .zip(item.chars())
                .take_while(|&(lhs, rhs)| lhs == rhs)
                .map(|(ch, _)| ch.len_utf8())
                .sum(),
        );
    }
    first.get(..len).unwrap_or(first).to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_clients::PollConfig;
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
    use luracs_core::theme::ColorScheme;
    use luracs_core::{
        AppCommand, IoManager, NewRoi, RunManager, SpectrogramManager, SpectrumManager,
    };
    use luracs_egui_kit::GuiAction;

    use super::*;

    #[test]
    fn console_input_and_send_button_stay_within_bounds() {
        for (width, font_size) in [(400.0_f32, 14.0_f32), (1200.0, 14.0), (400.0, 22.0)] {
            let dir = std::env::temp_dir()
                .join(format!("luracs_test_console_bounds_{width}_{font_size}"));
            let core = make_test_core(&dir);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui_kit::install_craft_runtime)
                .with_size(egui::vec2(width, 260.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    move |ui, (tab, app_core): &mut (ConsoleTab, AppCore)| {
                        ui.style_mut()
                            .text_styles
                            .insert(egui::TextStyle::Body, egui::FontId::proportional(font_size));
                        ui.style_mut().text_styles.insert(
                            egui::TextStyle::Button,
                            egui::FontId::proportional(font_size),
                        );
                        tab.render(ui, app_core);
                    },
                    (ConsoleTab::default(), core),
                );
            harness.run();

            let input_rect = harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, "Command")
                .rect();
            let button_rect = harness.get_by_label("Enter").rect();

            assert!(
                input_rect.min.x >= 0.0 && input_rect.max.x <= width + 0.5,
                "input out of bounds at width={width}, font={font_size}: {input_rect:?}"
            );
            assert!(
                button_rect.min.x >= input_rect.max.x - 0.5,
                "button overlapped input at width={width}, font={font_size}: input={input_rect:?}, btn={button_rect:?}"
            );
            assert!(
                button_rect.max.x <= width + 0.5,
                "button overflowed viewport at width={width}, font={font_size}: {button_rect:?}"
            );

            harness.state_mut().1.shutdown();
            drop(std::fs::remove_dir_all(&dir));
        }
    }

    #[test]
    fn console_tab_ui_commands_and_history() {
        let dir = std::env::temp_dir().join("luracs_test_console_tab");
        let mut core = make_test_core(&dir);
        drop(core.step_with_commands([AppCommand::AddRoi(Box::new(NewRoi::new(10.0, 20.0)))]));

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, app_core): &mut (ConsoleTab, AppCore)| {
                    tab.render(ui, app_core);
                    let cmds: Vec<AppCommand> = tab
                        .gui_actions
                        .drain()
                        .into_iter()
                        .filter_map(|action| {
                            if let GuiAction::Command(cmd) = action {
                                Some(*cmd)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !cmds.is_empty() {
                        app_core.step_with_commands(cmds);
                    }
                },
                (ConsoleTab::default(), core),
            );
        harness.run();
        assert!(
            harness
                .query_by_label("LuRaCs Console — type 'help' for available commands.")
                .is_some()
        );

        for cmd in [
            "help",
            "devices",
            "spectra",
            "rois",
            "roi add 30 40 --alias PeakX",
            "start",
            "stop",
            "reset",
            "bogus",
        ] {
            harness.state_mut().0.input = cmd.into();
            harness.get_by_label("Enter").click();
            harness.run();
        }
        assert!(
            harness
                .state()
                .0
                .output
                .iter()
                .any(|line| line.contains("unrecognized subcommand 'bogus'"))
        );
        assert!(harness.state().1.roi_manager().get_roi("ROI_1").is_some());

        // Clear output via "clear" command
        harness.state_mut().0.input = "clear".into();
        harness.get_by_label("Enter").click();
        harness.run();
        assert_eq!(harness.state().0.output, Vec::<String>::new());

        // History bounded + ArrowUp/ArrowDown navigation
        harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Command")
            .focus();
        harness.run();
        harness.key_press(egui::Key::ArrowUp);
        harness.run();
        assert_eq!(harness.state().0.input, "clear");
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert_eq!(harness.state().0.input, "");

        // Tab autocomplete keeps focus in the TextEdit instead of jumping UI elements
        harness.state_mut().0.input = "sto".into();
        harness.run();
        harness.key_press(egui::Key::Tab);
        harness.run();
        assert_eq!(harness.state().0.input, "stop ");

        // A second Tab still reaches the TextEdit (proving focus did not jump to another widget)
        harness.state_mut().0.input = "roi ".into();
        harness.run();
        harness.key_press(egui::Key::Tab);
        harness.run();
        assert!(
            harness
                .state()
                .0
                .output
                .iter()
                .any(|line| line.contains("roi add"))
        );

        harness.state_mut().1.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    fn make_test_core(dir: &Path) -> AppCore {
        drop(std::fs::remove_dir_all(dir));
        std::fs::create_dir_all(dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder().paths(paths).build().unwrap(),
        ));
        let spectrum_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let io_mgr = IoManager::from_settings(&settings.read_settings());
        let run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let sg_mgr = SpectrogramManager::new();
        AppCore::new(
            settings,
            run_mgr,
            spectrum_mgr,
            luracs_core::RoiManager::new(),
            sg_mgr,
            io_mgr,
            None,
            Arc::new(LogBuffer::new(32)),
        )
    }
}
