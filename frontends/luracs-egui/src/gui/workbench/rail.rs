//! Slim 42 px vertical Activity Rail along the left edge of the workbench.

use eframe::egui;

/// Fixed width of the left Activity Rail in logical pixels.
pub const ACTIVITY_RAIL_WIDTH: f32 = 42.0;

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

/// Renders the 42 px vertical Activity Rail (`Lib`, `Det`, `Doc` at top; `SI`, `Cfg` at bottom).
/// Returns an empty list and draws nothing when `state.locked` is `true` (SI mode).
pub fn render_activity_rail(ui: &mut egui::Ui, state: &RailViewState) -> Vec<RailAction> {
    if state.locked {
        return Vec::new();
    }

    let mut actions = Vec::new();
    let btn_size = egui::vec2(32.0, 28.0);

    ui.vertical_centered(|ui| {
        ui.add_space(4.0);

        if rail_button(ui, "Lib", "Data Library", state.data_library_open, btn_size).clicked() {
            actions.push(RailAction::ToggleDataLibrary);
        }
        ui.add_space(4.0);

        if rail_button(ui, "Det", "Detectors", state.detectors_open, btn_size).clicked() {
            actions.push(RailAction::ToggleDetectors);
        }
        ui.add_space(4.0);

        if rail_button(
            ui,
            "Doc",
            "Documentation",
            state.documentation_open,
            btn_size,
        )
        .clicked()
        {
            actions.push(RailAction::ToggleDocumentation);
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            if rail_button(ui, "Cfg", "Settings", state.settings_open, btn_size).clicked() {
                actions.push(RailAction::ToggleSettings);
            }
            ui.add_space(4.0);
            if rail_button(ui, "SI", "Toggle SI Mode", state.si_mode, btn_size).clicked() {
                actions.push(RailAction::ToggleSiMode);
            }
        });
    });

    actions
}

fn rail_button(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    selected: bool,
    size: egui::Vec2,
) -> egui::Response {
    let mut btn = egui::Button::new(egui::RichText::new(label).small()).min_size(size);
    if selected {
        btn = btn.fill(ui.visuals().selection.bg_fill);
    }
    ui.add(btn).on_hover_text(tooltip)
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
            ("Lib", RailAction::ToggleDataLibrary),
            ("Det", RailAction::ToggleDetectors),
            ("Doc", RailAction::ToggleDocumentation),
            ("SI", RailAction::ToggleSiMode),
            ("Cfg", RailAction::ToggleSettings),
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
        assert!(harness.query_by_label("Lib").is_none());
        assert!(harness.query_by_label("Det").is_none());
        assert!(harness.query_by_label("Cfg").is_none());
    }
}
