//! Slim 40 px vertical Craft Activity Rail along the left edge of the workbench.

use eframe::egui;
use luracs_ui_kit::{IconId, RailItem, ToolRail};

/// Fixed width of the left Activity Rail in logical pixels.
pub const ACTIVITY_RAIL_WIDTH: f32 = ToolRail::DEFAULT_WIDTH;

/// Actions emitted by [`render_activity_rail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailAction {
    ToggleDataLibrary,
    ToggleDetectors,
    ToggleDocumentation,
    ToggleSiMode,
    ToggleSettings,
}

/// Active/open indicators consumed by [`render_activity_rail`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RailViewState {
    pub data_library_open: bool,
    pub detectors_open: bool,
    pub documentation_open: bool,
    pub si_mode: bool,
    pub settings_open: bool,
    pub locked: bool,
}

/// Renders the Craft vertical [`ToolRail`] with crisp vector icons
/// (`Library`, `Detectors`, `Docs` at top; `SiMode`, `Settings` at bottom).
/// Returns an empty list and draws nothing when `state.locked` is `true` (SI mode).
pub fn render_activity_rail(ui: &mut egui::Ui, state: &RailViewState) -> Vec<RailAction> {
    if state.locked {
        return Vec::new();
    }

    let top_items = [
        RailItem::new("library", IconId::Library, "Data Library").active(state.data_library_open),
        RailItem::new("detectors", IconId::Detectors, "Detectors").active(state.detectors_open),
        RailItem::new("docs", IconId::Docs, "Documentation").active(state.documentation_open),
    ];
    let bottom_items = [
        RailItem::new("si_mode", IconId::SiMode, "Toggle SI Mode").active(state.si_mode),
        RailItem::new("settings", IconId::Settings, "Settings").active(state.settings_open),
    ];

    let rail_width = luracs_ui_theme::tokens_from_ctx(ui.ctx()).size.rail_width;
    let out = ToolRail::new("luracs_activity_rail", &top_items, &bottom_items)
        .width(rail_width)
        .show(ui);

    let mut actions = Vec::new();
    if let Some(id) = out.clicked.as_deref() {
        let action = match id {
            "library" => Some(RailAction::ToggleDataLibrary),
            "detectors" => Some(RailAction::ToggleDetectors),
            "docs" => Some(RailAction::ToggleDocumentation),
            "si_mode" => Some(RailAction::ToggleSiMode),
            "settings" => Some(RailAction::ToggleSettings),
            _ => None,
        };
        if let Some(act) = action {
            actions.push(act);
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
            actions: Vec<RailAction>,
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
            ("Data Library", RailAction::ToggleDataLibrary),
            ("Detectors", RailAction::ToggleDetectors),
            ("Documentation", RailAction::ToggleDocumentation),
            ("Toggle SI Mode", RailAction::ToggleSiMode),
            ("Settings", RailAction::ToggleSettings),
        ] {
            harness.get_by_label(label).click();
            harness.run();
            assert_eq!(
                harness.state().actions.last(),
                Some(&expected),
                "clicking rail button {label} must emit {expected:?}"
            );
        }

        // When locked (SI mode), the activity rail is hidden.
        harness.state_mut().view.locked = true;
        harness.run();
        assert!(harness.query_by_label("Data Library").is_none());
        assert!(harness.query_by_label("Detectors").is_none());
        assert!(harness.query_by_label("Settings").is_none());
    }
}
