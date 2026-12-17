//! System Log bottom tab displaying a filterable, auto-scrolling view of the
//! in-memory application log buffer.

use std::sync::Arc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui;

use crate::gui::layout::{UiMetrics, toolbar};
use luracs_core::logging::LogBuffer;

/// Filterable live log viewer tab backed by [`LogBuffer`].
pub struct SystemLogTab {
    filter: String,
    auto_scroll: bool,
}

impl SystemLogTab {
    /// Creates a new system log tab with auto-scroll enabled and an empty filter.
    pub const fn new() -> Self {
        Self {
            filter: String::new(),
            auto_scroll: true,
        }
    }

    /// Renders the filter toolbar and scrollable monospace log output.
    pub fn render(&mut self, ui: &mut egui::Ui, log_buffer: &Arc<LogBuffer>) {
        let metrics = UiMetrics::from_ui(ui);
        let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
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
                        && crate::gui::widgets::IconButton::new(crate::gui::widgets::IconId::Close)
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

        crate::gui::widgets::Divider::horizontal().show(ui);

        let lines = log_buffer.snapshot();
        let needle = self.filter.trim().to_ascii_lowercase();

        egui::Frame::NONE
            .fill(tokens.colors.surface.field)
            .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("system_log_scroll")
                    .auto_shrink([false, false])
                    .stick_to_bottom(self.auto_scroll)
                    .show(ui, |ui| {
                        for line in &lines {
                            if !needle.is_empty() && !line.to_ascii_lowercase().contains(&needle) {
                                continue;
                            }
                            ui.monospace(line);
                        }
                    });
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
    fn test_system_log_tab_filter_toggle_and_clear() {
        let buf = Arc::new(LogBuffer::new(16));
        buf.push("[INFO ] app: started".into());
        buf.push("[ERROR] link: connection lost".into());

        let tab = SystemLogTab::default();
        let buf_ref = Arc::clone(&buf);
        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
            |ui, (tab, buf): &mut (SystemLogTab, Arc<LogBuffer>)| {
                tab.render(ui, buf);
            },
            (tab, buf_ref),
        );

        harness.run();
        assert!(harness.query_by_label("[INFO ] app: started").is_some());
        assert!(
            harness
                .query_by_label("[ERROR] link: connection lost")
                .is_some()
        );

        // Filter to only "error"
        harness.state_mut().0.filter = "error".into();
        harness.run();
        assert!(harness.query_by_label("[INFO ] app: started").is_none());
        assert!(
            harness
                .query_by_label("[ERROR] link: connection lost")
                .is_some()
        );

        // Clear filter via Craft Close IconButton ("Clear filter")
        harness.get_by_label("Clear filter").click();
        harness.run();
        assert!(harness.state().0.filter.is_empty());
        assert!(harness.query_by_label("[INFO ] app: started").is_some());

        // Toggle Auto-scroll
        harness.get_by_label("Auto-scroll").click();
        harness.run();
        assert!(!harness.state().0.auto_scroll);

        // Clear buffer via "Clear" button
        harness.get_by_label("Clear").click();
        harness.run();
        assert_eq!(buf.len(), 0);
    }
}
