//! System Log bottom tab displaying a filterable, auto-scrolling view of the
//! in-memory application log buffer.

use std::sync::Arc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{
    Bind, Props as _, Show as _, ShowCollection as _, Sizing, WordSetCx as _,
};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::list::{
    EventLevel, EventList, EventListLayout, EventLog, EventLogState, EventWords, ListRow, LogEvent,
};
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::layout::{UiMetrics, toolbar};
use luracs_core::logging::LogBuffer;

/// Parses a formatted [`LogBuffer`] line (e.g. `"[ERROR] link: connection lost"`)
/// into a Craft [`LogEvent`] with its [`EventLevel`] and source target.
fn parse_log_event(id: u64, line: &str) -> LogEvent {
    let level = if line.starts_with("[ERROR]") {
        EventLevel::Error
    } else if line.starts_with("[WARN") {
        EventLevel::Warning
    } else {
        EventLevel::Info
    };

    let source = line
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
        .and_then(|(_, after)| after.split_once(": "))
        .map_or("app", |(src, _)| src);

    LogEvent::new(id, level, source, line, 0)
}

/// Filterable live log viewer tab backed by [`LogBuffer`].
pub struct SystemLogTab {
    filter: String,
    auto_scroll: bool,
    log_state: EventLogState,
}

impl SystemLogTab {
    /// Creates a new system log tab with auto-scroll enabled and an empty filter.
    pub fn new() -> Self {
        Self {
            filter: String::new(),
            auto_scroll: true,
            log_state: EventLogState::default(),
        }
    }

    /// Renders the filter toolbar and Craft [`EventList`] log output.
    pub fn render(&mut self, ui: &mut egui::Ui, log_buffer: &Arc<LogBuffer>) {
        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(
                tokens.size.pad_sm as i8,
                tokens.size.gap_xs as i8,
            ))
            .show(ui, |ui| {
                toolbar(ui, |ui| {
                    ui.label("Filter:");
                    let filter_w = metrics.clamp_em(14.0, 140.0, 240.0);
                    ui.allocate_ui(egui::vec2(filter_w, ui.spacing().interact_size.y), |ui| {
                        TextField::search("Filter logs", Bind::bound(&mut self.filter))
                            .placeholder("Search logs…")
                            .clear_button(false)
                            .sizing(Sizing::FillWidth)
                            .show(ui);
                    });
                    if !self.filter.is_empty()
                        && luracs_egui_kit::widgets::IconButton::new(luracs_egui_kit::widgets::IconId::Close)
                            .tooltip("Clear filter")
                            .show(ui)
                            .clicked()
                    {
                        self.filter.clear();
                    }
                    Checkbox::new(Bind::bound(&mut self.auto_scroll))
                        .label("Auto-scroll")
                        .show(ui);
                    if Button::new("Clear")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        log_buffer.clear();
                    }
                });
            });

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        let lines = log_buffer.snapshot();
        let needle = self.filter.trim().to_ascii_lowercase();
        let events: Vec<LogEvent> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| needle.is_empty() || line.to_ascii_lowercase().contains(&needle))
            .map(|(idx, line)| parse_log_event(idx as u64 + 1, line))
            .collect();

        let log = EventLog::new(&events, &self.log_state).oldest_first();
        let mut list = EventList::new("System Log");
        if self.auto_scroll {
            list = list.layout(EventListLayout::Console);
        }
        list.show_items(ui, &log, &mut |_, icx| {
            let Some(event) = log.event(icx.at) else {
                return ListRow::spacer();
            };
            event.console_row(&icx.words::<EventWords>(), icx.format())
        });
    }
}

impl Default for SystemLogTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn test_system_log_tab_zero_and_single_entry() {
        let buf = Arc::new(LogBuffer::new(16));
        let tab = SystemLogTab::default();
        let buf_ref = Arc::clone(&buf);
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(640.0, 240.0))
            .build_ui_state(
                |ui, (tab, buf): &mut (SystemLogTab, Arc<LogBuffer>)| {
                    tab.render(ui, buf);
                },
                (tab, buf_ref),
            );

        // 0 entries: renders cleanly without panicking and shows Craft empty text.
        harness.run();
        assert!(harness.query_by_label("No events.").is_some());

        // 1 entry: renders cleanly with Info level.
        buf.push("[INFO ] app: ready".into());
        harness.run();
        assert!(harness.query_by_label("No events.").is_none());
        assert!(harness.query_by_label("[INFO ] app: ready, Info").is_some());
    }

    #[test]
    fn test_system_log_tab_filter_toggle_and_clear() {
        let buf = Arc::new(LogBuffer::new(16));
        buf.push("[INFO ] app: started".into());
        buf.push("[WARN ] detector: low battery".into());
        buf.push("[ERROR] link: connection lost".into());

        let tab = SystemLogTab::default();
        let buf_ref = Arc::clone(&buf);
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(640.0, 240.0))
            .build_ui_state(
                |ui, (tab, buf): &mut (SystemLogTab, Arc<LogBuffer>)| {
                    tab.render(ui, buf);
                },
                (tab, buf_ref),
            );

        harness.run();
        assert!(harness.query_by_label("[INFO ] app: started, Info").is_some());
        assert!(
            harness
                .query_by_label("[WARN ] detector: low battery, Warning")
                .is_some()
        );
        assert!(
            harness
                .query_by_label("[ERROR] link: connection lost, Error")
                .is_some()
        );

        // Filter to only "error"
        harness.state_mut().0.filter = "error".into();
        harness.run();
        assert!(harness.query_by_label("[INFO ] app: started, Info").is_none());
        assert!(
            harness
                .query_by_label("[WARN ] detector: low battery, Warning")
                .is_none()
        );
        assert!(
            harness
                .query_by_label("[ERROR] link: connection lost, Error")
                .is_some()
        );

        // Clear filter via Craft Close IconButton ("Clear filter")
        harness.get_by_label("Clear filter").click();
        harness.run();
        assert!(harness.state().0.filter.is_empty());
        assert!(harness.query_by_label("[INFO ] app: started, Info").is_some());

        // Toggle Auto-scroll
        harness.get_by_label("Auto-scroll").click();
        harness.run();
        assert!(!harness.state().0.auto_scroll);

        // Clear buffer via "Clear" button
        harness.get_by_label("Clear").click();
        harness.run();
        assert_eq!(buf.len(), 0);
        assert!(harness.query_by_label("No events.").is_some());
    }
}
