//! Shared table, select-all checkbox, and form grid helpers for `luracs-egui`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use eframe::egui;

use crate::gui::layout::UiMetrics;

/// Standard placeholder for missing/empty table and detail values.
pub const MISSING_VALUE: &str = "—";

/// Renders a scrollable, striped data table built on `ScrollArea::both` and `egui::Grid`.
pub fn data_table(
    ui: &mut egui::Ui,
    id: impl Hash,
    max_height: Option<f32>,
    add_rows: impl FnOnce(&mut egui::Ui),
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
pub fn form_grid(
    ui: &mut egui::Ui,
    id: impl Hash,
    num_columns: usize,
    add_rows: impl FnOnce(&mut egui::Ui),
) {
    let base_id = hash_id(id);
    let metrics = UiMetrics::from_ui(ui);
    egui::Grid::new(base_id)
        .num_columns(num_columns)
        .spacing([metrics.em(0.85), metrics.gap.y.max(metrics.em(0.55))])
        .show(ui, add_rows);
}

fn hash_id(id: impl Hash) -> u64 {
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
    let indeterminate = total_count > 0 && selected_count > 0 && selected_count < total_count;
    let mut checked = all_selected;
    let label = if all_selected {
        "Deselect all"
    } else {
        "Select all"
    };
    let resp = ui
        .add_enabled(
            total_count > 0,
            egui::Checkbox::without_text(&mut checked).indeterminate(indeterminate),
        )
        .on_hover_text(label);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, total_count > 0, all_selected, label)
    });
    if resp.changed() {
        Some(!all_selected)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn click_select_all(selected_count: usize, total_count: usize) -> Option<bool> {
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
        harness.get_by_role(egui::accesskit::Role::CheckBox).click();
        harness.step();
        *harness.state()
    }

    #[test]
    fn data_table_and_form_grid_render_cleanly() {
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
        assert_eq!(click_select_all(0, 0), None);
        assert_eq!(click_select_all(0, 3), Some(true));
        assert_eq!(click_select_all(3, 3), Some(false));
        assert_eq!(click_select_all(1, 3), Some(true));
    }
}
