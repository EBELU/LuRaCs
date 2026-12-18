//! Colour-swatch popover picker backed by [`craft_color_ui::ui::ColorPopover`].

use craft_color_ui::ui::{ColorPickerLayout, ColorPopover, PickedColor};
use craft_ui_contract::contract::Bind;
use eframe::egui;

use crate::theme_egui::{color32_to_srgba, srgba_to_color32};

/// Renders a colour swatch that opens a [`craft_color_ui::ui::ColorPopover`] on click.
///
/// Returns `true` when `color` was modified by the user during this pass.
pub fn color_edit_popover(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    label: impl Into<String>,
    color: &mut egui::Color32,
    with_alpha: bool,
) -> bool {
    let before = *color;
    let mut picked = PickedColor::rgb(color32_to_srgba(before));
    let label = label.into();
    let out = ui
        .push_id(id_salt, |ui| {
            ColorPopover::new(label, Bind::bound(&mut picked))
                .picker(move |picker| {
                    picker
                        .layout(ColorPickerLayout::Full)
                        .alpha(with_alpha)
                })
                .show(ui)
        })
        .inner;
    if !out.events.is_empty() {
        let updated = srgba_to_color32(picked.color);
        if updated != before {
            *color = updated;
            return true;
        }
    }
    false
}
