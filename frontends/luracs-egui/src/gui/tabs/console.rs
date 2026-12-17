//! Console bottom tab: interactive script-engine REPL with history,
//! Tab autocomplete, and output log.

use std::collections::VecDeque;

use craft_theme::Variant;
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;
use luracs_core::AppCore;
use luracs_headless::ScriptEngine;

use crate::gui::GuiActionQueue;
use crate::gui::layout::{ScrollMode, SizeSpec, Split, UiMetrics};

const MAX_HISTORY: usize = 200;

/// Interactive console tab providing a REPL over [`ScriptEngine`] with command
/// history and `Tab` completion.
pub struct ConsoleTab {
    history: VecDeque<String>,
    history_idx: usize,
    input: String,
    output: Vec<String>,
    engine: ScriptEngine,
    /// Outbound UI actions and core commands produced by executed console commands.
    pub gui_actions: GuiActionQueue,
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut len = first.len();
    for item in &items[1..] {
        len = len.min(
            first
                .chars()
                .zip(item.chars())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum(),
        );
    }
    first[..len].to_string()
}

impl ConsoleTab {
    fn execute(&mut self, core: &AppCore, cmd: &str) -> bool {
        if self.history.len() == MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(cmd.to_string());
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

    /// Creates a new console tab initialized with the welcome banner and GUI
    /// script engine.
    pub fn new() -> Self {
        Self {
            history: VecDeque::with_capacity(MAX_HISTORY),
            history_idx: 0,
            input: String::new(),
            output: vec!["LuRaCs Console — type 'help' for available commands.".to_string()],
            engine: ScriptEngine::gui_console(),
            gui_actions: GuiActionQueue::new(),
        }
    }

    /// Appends a single output line to the console log buffer.
    pub fn push_output(&mut self, line: impl Into<String>) {
        self.output.push(line.into());
    }

    /// Renders the scrollable console output log and command input strip.
    pub fn render(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        let mut submitted: Option<String> = None;
        let metrics = UiMetrics::from_ui(ui);
        let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
        let input_h = metrics.row_h + metrics.gap.y;
        let button_w = metrics.clamp_em(4.5, 56.0, 96.0);
        let state_cell = std::cell::RefCell::new((&mut *self, &mut submitted));

        Split::vertical("console_tab_split")
            .pane(SizeSpec::Fill { min: 40.0 }, ScrollMode::None, |ui| {
                let (tab, _) = &*state_cell.borrow();
                egui::Frame::NONE
                    .fill(tokens.colors.surface.field)
                    .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("console_output_scroll")
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in &tab.output {
                                    ui.monospace(line);
                                }
                            });
                    });
            })
            .pane(SizeSpec::Fixed(input_h + 10.0), ScrollMode::None, |ui| {
                crate::gui::widgets::Divider::horizontal().show(ui);
                ui.add_space(2.0);
                let mut enter_clicked = false;
                let mut enter_pressed = false;
                let mut input_id: Option<egui::Id> = None;

                Split::horizontal("console_input_split")
                    .pane(SizeSpec::Fill { min: 80.0 }, ScrollMode::None, |ui| {
                        let (tab, _) = &mut *state_cell.borrow_mut();
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut tab.input)
                                .desired_width(f32::INFINITY)
                                .hint_text("Enter command…")
                                .font(egui::TextStyle::Monospace)
                                .lock_focus(true),
                        );
                        input_id = Some(resp.id);

                        if resp.has_focus() {
                            let mut input_updated = false;
                            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp))
                                && !tab.history.is_empty()
                            {
                                tab.history_idx = tab.history_idx.saturating_sub(1);
                                if let Some(cmd) = tab.history.get(tab.history_idx) {
                                    tab.input = cmd.clone();
                                    input_updated = true;
                                }
                            } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown))
                                && !tab.history.is_empty()
                            {
                                let len = tab.history.len();
                                tab.history_idx = (tab.history_idx + 1).min(len);
                                tab.input = tab
                                    .history
                                    .get(tab.history_idx)
                                    .cloned()
                                    .unwrap_or_default();
                                input_updated = true;
                            } else if ui
                                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                            {
                                let matches = tab.engine.complete(&tab.input, core);
                                if matches.len() == 1 {
                                    tab.input = format!("{} ", matches[0]);
                                    input_updated = true;
                                } else if matches.len() > 1 {
                                    let lcp = longest_common_prefix(&matches);
                                    if lcp.len() > tab.input.len() {
                                        tab.input = lcp;
                                        input_updated = true;
                                    }
                                    tab.output.push(matches.join("  "));
                                }
                            }
                            if input_updated
                                && let Some(mut state) =
                                    egui::TextEdit::load_state(ui.ctx(), resp.id)
                            {
                                let ccursor = egui::text::CCursor::new(tab.input.chars().count());
                                state
                                    .cursor
                                    .set_char_range(Some(egui::text::CCursorRange::one(ccursor)));
                                state.store(ui.ctx(), resp.id);
                            }
                        }

                        enter_pressed =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    })
                    .pane(SizeSpec::Fixed(button_w), ScrollMode::None, |ui| {
                        if Button::new("Enter")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .clicked()
                        {
                            enter_clicked = true;
                        }
                    })
                    .show(ui);

                let (tab, submitted_ref) = &mut *state_cell.borrow_mut();
                if (enter_clicked || enter_pressed) && !tab.input.trim().is_empty() {
                    **submitted_ref = Some(tab.input.trim().to_string());
                    tab.input.clear();
                    if let Some(id) = input_id {
                        ui.ctx().memory_mut(|m| m.request_focus(id));
                    }
                }
            })
            .show(ui);

        if let Some(cmd) = submitted {
            let exit_requested = self.execute(core, &cmd);
            if exit_requested {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

impl Default for ConsoleTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use crate::gui::GuiAction;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::PollConfig;
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt};
    use luracs_core::theme::ColorScheme;
    use luracs_core::{
        AppCommand, IoManager, NewRoi, RunManager, SpectrogramManager, SpectrumManager,
    };

    use super::*;

    #[test]
    fn console_input_and_send_button_stay_within_bounds() {
        for (width, font_size) in [(400.0_f32, 14.0_f32), (1200.0, 14.0), (400.0, 22.0)] {
            let dir = std::env::temp_dir().join(format!(
                "luracs_test_console_bounds_{}_{}",
                width as u32, font_size as u32
            ));
            let core = make_test_core(&dir);
            let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
                .with_size(egui::vec2(width, 260.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    move |ui, (tab, core): &mut (ConsoleTab, AppCore)| {
                        ui.style_mut()
                            .text_styles
                            .insert(egui::TextStyle::Body, egui::FontId::proportional(font_size));
                        ui.style_mut().text_styles.insert(
                            egui::TextStyle::Button,
                            egui::FontId::proportional(font_size),
                        );
                        tab.render(ui, core);
                    },
                    (ConsoleTab::default(), core),
                );
            harness.run();

            let input_rect = harness.get_by_role(egui::accesskit::Role::TextInput).rect();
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
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let sg = SpectrogramManager::new();
        AppCore::new(
            settings,
            rm,
            sm,
            luracs_core::RoiManager::new(),
            sg,
            io,
            None,
            Arc::new(LogBuffer::new(32)),
        )
    }

    #[test]
    fn test_console_tab_ui_commands_and_history() {
        let dir = std::env::temp_dir().join("luracs_test_console_tab");
        let mut core = make_test_core(&dir);
        drop(core.step_with_commands([AppCommand::AddRoi(Box::new(NewRoi::new(10.0, 20.0)))]));

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, core): &mut (ConsoleTab, AppCore)| {
                    tab.render(ui, core);
                    let cmds: Vec<AppCommand> = tab
                        .gui_actions
                        .drain()
                        .into_iter()
                        .filter_map(|e| match e {
                            GuiAction::Command(c) => Some(*c),
                            _ => None,
                        })
                        .collect();
                    if !cmds.is_empty() {
                        core.step_with_commands(cmds);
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
                .any(|l| l.contains("unrecognized subcommand 'bogus'"))
        );
        assert!(harness.state().1.roi_manager().get_roi("ROI_1").is_some());

        // Clear output via "clear" command
        harness.state_mut().0.input = "clear".into();
        harness.get_by_label("Enter").click();
        harness.run();
        assert!(harness.state().0.output.is_empty());

        // History bounded + ArrowUp/ArrowDown navigation
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .focus();
        harness.run();
        harness.key_press(egui::Key::ArrowUp);
        harness.run();
        assert_eq!(harness.state().0.input, "clear");
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert!(harness.state().0.input.is_empty());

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
                .any(|l| l.contains("roi add"))
        );

        harness.state_mut().1.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }
}
