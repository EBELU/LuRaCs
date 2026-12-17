//! Slim 40 px vertical Craft Activity Rail along the left edge of the workbench.

use eframe::egui;

use crate::gui::widgets::{IconButton, IconId};
use crate::theme_egui::tokens_from_ctx;

/// Fixed width of the left Activity Rail in logical pixels.
pub const ACTIVITY_RAIL_WIDTH: f32 = 40.0;

/// Active/open indicators consumed by [`render_activity_rail`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RailViewState {
    /// Whether the Data Library dock panel is currently open.
    pub data_library_open: bool,
    /// Whether the Detectors dock panel is currently open.
    pub detectors_open: bool,
    /// Whether the floating Documentation window is open.
    pub documentation_open: bool,
    /// Whether SI Mode is active.
    pub si_mode: bool,
    /// Whether the floating Settings window is open.
    pub settings_open: bool,
    /// Whether the active preset is locked (hides the rail completely).
    pub locked: bool,
}

/// Renders the Craft vertical activity rail with crisp vector icons
/// (`Library`, `Detectors`, `Docs` at top; `SiMode`, `Settings` at bottom).
/// Emits canonical [`CommandRegistry`](luracs_core::command_registry::CommandRegistry) IDs,
/// and returns an empty list while drawing nothing when `state.locked` is `true` (SI mode).
pub fn render_activity_rail(ui: &mut egui::Ui, state: &RailViewState) -> Vec<&'static str> {
    if state.locked {
        return Vec::new();
    }

    let tokens = tokens_from_ctx(ui.ctx());
    let rail_width = tokens.size.rail_width;
    let top_items: [(&'static str, IconId, &'static str, bool); 3] = [
        (
            "panel.data_library.focus",
            IconId::Library,
            "Data Library",
            state.data_library_open,
        ),
        (
            "panel.detectors.focus",
            IconId::Crosshair,
            "Detectors",
            state.detectors_open,
        ),
        (
            "help.documentation.open",
            IconId::Docs,
            "Documentation",
            state.documentation_open,
        ),
    ];
    let bottom_items: [(&'static str, IconId, &'static str, bool); 2] = [
        (
            "options.si_mode.toggle",
            IconId::Focus,
            "Toggle SI Mode",
            state.si_mode,
        ),
        (
            "options.settings.open",
            IconId::Settings,
            "Settings",
            state.settings_open,
        ),
    ];

    let mut actions = Vec::new();
    let frame = egui::Frame::NONE
        .fill(tokens.colors.surface.chrome)
        .inner_margin(egui::Margin::symmetric(4, 6));
    frame.show(ui, |ui| {
        ui.set_min_width(rail_width - 8.0);
        ui.set_min_height(ui.available_height());
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = tokens.size.gap_sm;
            for (cmd, icon, tooltip, active) in top_items {
                if IconButton::new(icon)
                    .active(active)
                    .size(30.0)
                    .tooltip(tooltip)
                    .show(ui)
                    .clicked()
                {
                    actions.push(cmd);
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = tokens.size.gap_sm;
                for (cmd, icon, tooltip, active) in bottom_items.into_iter().rev() {
                    if IconButton::new(icon)
                        .active(active)
                        .size(30.0)
                        .tooltip(tooltip)
                        .show(ui)
                        .clicked()
                    {
                        actions.push(cmd);
                    }
                }
            });
        });
    });

    actions
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn activity_rail_hidden_in_si_mode_and_toggles_panels() {
        struct State {
            view: RailViewState,
            actions: Vec<&'static str>,
        }

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, st: &mut State| {
                    if !st.view.locked {
                        egui::Panel::left("activity_rail")
                            .exact_size(ACTIVITY_RAIL_WIDTH)
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                st.actions.extend(render_activity_rail(ui, &st.view));
                            });
                    }
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    view: RailViewState::default(),
                    actions: Vec::new(),
                },
            );

        harness.run();

        for (label, expected) in [
            ("Data Library", "panel.data_library.focus"),
            ("Detectors", "panel.detectors.focus"),
            ("Documentation", "help.documentation.open"),
            ("Toggle SI Mode", "options.si_mode.toggle"),
            ("Settings", "options.settings.open"),
        ] {
            harness.get_by_label(label).click();
            harness.run();
            assert_eq!(
                harness.state().actions.last(),
                Some(&expected),
                "clicking rail button {label} must emit {expected:?}"
            );
        }

        // When locked (SI mode), the activity rail is hidden and direct render_activity_rail returns empty.
        harness.state_mut().view.locked = true;
        harness.run();
        assert!(harness.query_by_label("Data Library").is_none());
        assert!(harness.query_by_label("Detectors").is_none());
        assert!(harness.query_by_label("Settings").is_none());

        let mut locked_harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(200.0, 200.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, out: &mut Option<Vec<&'static str>>| {
                    *out = Some(render_activity_rail(
                        ui,
                        &RailViewState {
                            locked: true,
                            ..Default::default()
                        },
                    ));
                },
                None,
            );
        locked_harness.run();
        assert_eq!(*locked_harness.state(), Some(Vec::new()));
    }
}
