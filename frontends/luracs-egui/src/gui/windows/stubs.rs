//! Placeholder screen and window stubs for staged UI modules.

#![allow(dead_code, reason = "placeholder stubs for unported views")]

use eframe::egui;

use crate::gui::chrome::{ViewportShell, WindowPolicy};

/// Placeholder top-area screen rendering a centered "not yet ported" label.
pub struct Stub {
    label: &'static str,
}

impl Stub {
    /// Creates a new [`Stub`] screen displaying `label`.
    pub const fn new(label: &'static str) -> Self {
        Self { label }
    }

    /// Renders the centered placeholder label inside `ui`.
    pub fn render(&self, ui: &mut egui::Ui) {
        ui.centered_and_justified(|ui| {
            ui.label(format!("{} — not yet ported", self.label));
        });
    }
}

/// Placeholder secondary viewport window rendering a "not yet ported" label.
pub struct StubWindow {
    label: &'static str,
    /// Whether the placeholder viewport is currently open.
    pub open: bool,
}

impl StubWindow {
    /// Creates a closed [`StubWindow`] displaying `label`.
    pub const fn new(label: &'static str) -> Self {
        Self { label, open: false }
    }

    /// Marks the placeholder viewport as open.
    pub const fn open(&mut self) {
        self.open = true;
    }

    /// Renders the placeholder viewport when [`Self::open`] is `true`.
    pub fn render(&mut self, ui: &egui::Ui) {
        if !self.open {
            return;
        }
        let mut close_requested = false;
        let outcome = ViewportShell::new(
            self.label,
            self.label,
            WindowPolicy::Fixed {
                base_size: [340.0, 140.0],
            },
        )
        .show(
            ui,
            |ui| {
                ui.label(format!("{} — not yet ported", self.label));
            },
            |_| {},
            |ui| {
                if ui.button("Close").clicked() {
                    close_requested = true;
                }
            },
        );
        if close_requested || outcome.close_requested {
            self.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn test_stub_and_stub_window_render() {
        let mut harness = Harness::new_ui_state(
            |ui, (stub, win): &mut (Stub, StubWindow)| {
                stub.render(ui);
                win.render(ui);
            },
            (Stub::new("PanelA"), StubWindow::new("WinB")),
        );

        harness.run();
        assert!(harness.query_by_label("PanelA — not yet ported").is_some());
        assert!(!harness.state().1.open);

        harness.state_mut().1.open();
        assert!(harness.state().1.open);
        harness.run();
    }
}
