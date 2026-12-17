//! Colour-swatch popover picker backed by [`craft_color_ui::ui::ColorPopover`].

use craft_color_ui::ui::{ColorPopover, PickedColor};
use craft_theme::Srgba;
use craft_ui_contract::contract::Bind;
use eframe::egui;

fn color32_to_srgba(color: egui::Color32) -> Srgba {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    Srgba::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    )
}

fn srgba_to_color32(color: Srgba) -> egui::Color32 {
    let [r, g, b, a] = color.to_rgba().0;
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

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
                .picker(move |picker| picker.alpha(with_alpha))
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
