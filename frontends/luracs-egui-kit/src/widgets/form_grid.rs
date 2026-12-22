//! Shared table, select-all checkbox, and form grid helpers for `luracs-egui`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher as _};

use craft_behavior::Mixed;
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;

use crate::layout::UiMetrics;

/// Standard placeholder for missing/empty table and detail values.
pub const MISSING_VALUE: &str = "—";

/// Renders a scrollable, striped data table built on `ScrollArea::both` and `egui::Grid`.
pub fn data_table<Id: Hash, F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    id: Id,
    max_height: Option<f32>,
    add_rows: F,
) {
    let base_id = hash_id(id);
    let metrics = UiMetrics::from_ui(ui);
    let mut scroll = egui::ScrollArea::both()
        .id_salt((base_id, "scroll"))
        .auto_shrink([false, false]);
    if let Some(height) = max_height {
        scroll = scroll.max_height(height);
    }
    scroll.show(ui, |ui| {
        egui::Grid::new((base_id, "grid"))
            .striped(true)
            .spacing([metrics.em(0.85), metrics.gap.y.max(metrics.em(0.4))])
            .show(ui, add_rows);
    });
}

/// Renders a multi-column form grid with font-relative spacing.
pub fn form_grid<Id: Hash, F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    id: Id,
    num_columns: usize,
    add_rows: F,
) {
    let base_id = hash_id(id);
    let metrics = UiMetrics::from_ui(ui);
    egui::Grid::new(base_id)
        .num_columns(num_columns)
        .spacing([metrics.em(0.85), metrics.gap.y.max(metrics.em(0.55))])
        .show(ui, add_rows);
}

fn hash_id<Id: Hash>(id: Id) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// Renders a tri-state select-all header checkbox (`0/N`, `1..N/N`, or `N/N`).
///
/// Returns `Some(true)` to select all, `Some(false)` to deselect all, or `None` if unchanged.
#[must_use]
pub fn select_all_checkbox(
    ui: &mut egui::Ui,
    selected_count: usize,
    total_count: usize,
) -> Option<bool> {
    let all_selected = total_count > 0 && selected_count >= total_count;
    let state = if total_count == 0 || selected_count == 0 {
        Mixed::Same(false)
    } else if all_selected {
        Mixed::Same(true)
    } else {
        Mixed::Mixed
    };
    let label = if all_selected {
        "Deselect all"
    } else {
        "Select all"
    };
    let resp = Checkbox::new(Bind::given(state))
        .enabled(total_count > 0)
        .tooltip(label)
        .description(label)
        .show(ui);
    resp.value().copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    fn click_select_all(
        selected_count: usize,
        total_count: usize,
        expected_toggled: egui::accesskit::Toggled,
    ) -> Option<bool> {
        use egui_kittest::kittest::NodeT as _;

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(200.0, 100.0))
            .build_ui_state(
                move |ui, result: &mut Option<bool>| {
                    if let Some(next) = select_all_checkbox(ui, selected_count, total_count) {
                        *result = Some(next);
                    }
                },
                None,
            );
        harness.run();
        let cb = harness.get_by_role(egui::accesskit::Role::CheckBox);
        assert_eq!(cb.accesskit_node().toggled(), Some(expected_toggled));
        cb.click();
        harness.step();
        *harness.state()
    }

    #[test]
    fn data_table_and_form_grid_render_cleanly() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(400.0, 300.0))
            .build_ui_state(
                |ui, (table_rendered, form_rendered): &mut (bool, bool)| {
                    data_table(ui, "test_data_table", Some(120.0), |ui| {
                        ui.label("Header");
                        ui.end_row();
                        ui.label(MISSING_VALUE);
                        ui.end_row();
                        *table_rendered = true;
                    });

                    form_grid(ui, "test_form_grid", 2, |ui| {
                        ui.label("Field:");
                        ui.label("Value");
                        ui.end_row();
                        *form_rendered = true;
                    });
                },
                (false, false),
            );
        harness.run();

        let (table_rendered, form_rendered) = *harness.state();
        assert!(table_rendered);
        assert!(form_rendered);
    }

    #[test]
    fn missing_value_is_em_dash() {
        assert_eq!(MISSING_VALUE, "—");
    }

    #[test]
    fn select_all_checkbox_toggles_between_all_and_none() {
        use egui::accesskit::Toggled;
        assert_eq!(click_select_all(0, 0, Toggled::False), None);
        assert_eq!(click_select_all(0, 5, Toggled::False), Some(true));
        assert_eq!(click_select_all(2, 5, Toggled::Mixed), Some(true));
        assert_eq!(click_select_all(5, 5, Toggled::True), Some(false));
    }
}
