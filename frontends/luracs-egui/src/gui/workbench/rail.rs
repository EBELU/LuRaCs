//! Slim 40 px vertical Craft Activity Rail along the left edge of the workbench.

use eframe::egui;
use luracs_ui_kit::{IconId, RailItem, ToolRail};

/// Fixed width of the left Activity Rail in logical pixels.
pub const ACTIVITY_RAIL_WIDTH: f32 = ToolRail::DEFAULT_WIDTH;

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

/// Renders the Craft vertical [`ToolRail`] with crisp vector icons
/// (`Library`, `Detectors`, `Docs` at top; `SiMode`, `Settings` at bottom).
/// Emits canonical [`CommandRegistry`](luracs_core::command_registry::CommandRegistry) IDs,
/// and returns an empty list while drawing nothing when `state.locked` is `true` (SI mode).
pub fn render_activity_rail(ui: &mut egui::Ui, state: &RailViewState) -> Vec<&'static str> {
    if state.locked {
        return Vec::new();
    }

    let top_items = [
        RailItem::new("panel.data_library.focus", IconId::Library, "Data Library")
            .active(state.data_library_open),
        RailItem::new("panel.detectors.focus", IconId::Crosshair, "Detectors")
            .active(state.detectors_open),
        RailItem::new("help.documentation.open", IconId::Docs, "Documentation")
            .active(state.documentation_open),
    ];
    let bottom_items = [
        RailItem::new("options.si_mode.toggle", IconId::Focus, "Toggle SI Mode")
            .active(state.si_mode),
        RailItem::new("options.settings.open", IconId::Settings, "Settings")
            .active(state.settings_open),
    ];

    let rail_width = luracs_ui_kit::theme::tokens_from_ctx(ui.ctx()).size.rail_width;
    let out = ToolRail::new("luracs_activity_rail", &top_items, &bottom_items)
        .width(rail_width)
        .show(ui);

    let mut actions = Vec::new();
    if let Some(id) = out.clicked.as_deref() {
        let cmd_id = match id {
            "panel.data_library.focus" => Some("panel.data_library.focus"),
            "panel.detectors.focus" => Some("panel.detectors.focus"),
            "help.documentation.open" => Some("help.documentation.open"),
            "options.si_mode.toggle" => Some("options.si_mode.toggle"),
            "options.settings.open" => Some("options.settings.open"),
            _ => None,
        };
        if let Some(cmd) = cmd_id {
            actions.push(cmd);
        }
    }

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

        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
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

        let mut locked_harness = Harness::builder()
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
