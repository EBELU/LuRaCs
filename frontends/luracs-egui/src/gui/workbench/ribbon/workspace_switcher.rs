//! Workspace switcher dropdown button and preset management popup (select, reset, inline rename,
//! delete, and save-as).

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::text::TextField;
use eframe::egui;

use super::chrome::{f32_to_u8_clamped, layout_truncated_singleline};
use super::{RibbonAction, RibbonState};
use crate::gui::widgets::{IconId, paint_icon};
use crate::gui::workbench::WorkspacePreset;
use crate::gui::workbench::layouts::preset_name_exists_case_insensitive;
use crate::theme_egui::tokens_from_ctx;

#[derive(Clone, Copy)]
enum SwitcherVisualState {
    Disabled,
    Hovered,
    Idle,
    Open,
    Pressed,
}

pub(super) fn render_workspace_switcher(
    right_ui: &mut egui::Ui,
    presets: &[WorkspacePreset],
    active_preset_id: &str,
    compact_ws: bool,
    ctrl_h: f32,
    ribbon_state: &mut RibbonState,
    actions: &mut Vec<RibbonAction>,
) {
    let tokens = tokens_from_ctx(right_ui.ctx());
    let em = tokens.typography.body;
    let popup_min_w = (em * 20.0).max(260.0);
    let rename_edit_w = (em * 10.0).max(120.0);
    let save_edit_w = (em * 13.0).max(160.0);

    let active_preset = presets.iter().find(|preset| preset.id == active_preset_id);
    let active_name = active_preset.map_or("Workspace", |preset| preset.name.as_str());
    let active_is_builtin = active_preset.is_some_and(|preset| preset.built_in);

    let popup_id = right_ui.make_persistent_id("workspace_switcher_menu");
    let is_open = egui::Popup::is_id_open(right_ui.ctx(), popup_id);
    let btn_resp =
        draw_workspace_switcher_button(right_ui, active_name, compact_ws, ctrl_h, is_open);

    egui::Popup::menu(&btn_resp)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|popup_ui| {
            popup_ui.set_min_width(popup_min_w);
            popup_ui.spacing_mut().item_spacing.y = 4.0;

            for preset in presets
                .iter()
                .filter(|preset| preset.built_in && !preset.locked)
            {
                let selected = preset.id == active_preset_id;
                if draw_workspace_menu_item(popup_ui, &preset.name, selected).clicked() {
                    if !selected {
                        actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                    }
                    popup_ui.close();
                }
            }

            let user_presets: Vec<&WorkspacePreset> = presets
                .iter()
                .filter(|preset| !preset.built_in && !preset.locked)
                .collect();
            if !user_presets.is_empty() {
                Divider::horizontal().show(popup_ui);
                popup_ui.label(egui::RichText::new("User Workspaces").small().weak());
                for preset in user_presets {
                    let selected = preset.id == active_preset_id;
                    let is_renaming =
                        ribbon_state.renaming_preset_id.as_deref() == Some(preset.id.as_str());
                    if is_renaming {
                        render_user_preset_rename_row(
                            popup_ui,
                            presets,
                            preset,
                            rename_edit_w,
                            ribbon_state,
                            actions,
                        );
                    } else {
                        render_user_preset_row(popup_ui, preset, selected, ribbon_state, actions);
                    }
                }
            }

            Divider::horizontal().show(popup_ui);
            if Button::new("Reset Active Preset")
                .variant(Variant::SECONDARY)
                .enabled(active_is_builtin)
                .show(popup_ui)
                .clicked()
            {
                actions.push(RibbonAction::Command("workspace.preset.reset"));
                popup_ui.close();
            }

            render_new_workspace_row(popup_ui, presets, save_edit_w, ribbon_state, actions);
        });

    if !egui::Popup::is_id_open(right_ui.ctx(), popup_id) {
        ribbon_state.clear_popup_drafts();
    }
}

fn draw_workspace_menu_item(ui: &mut egui::Ui, name: &str, selected: bool) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let font = egui::FontId::proportional(tokens.typography.body);
    let fg = if selected {
        tokens.colors.accent.accent
    } else {
        tokens.colors.text.primary
    };
    let pad_x = tokens.size.pad_sm;
    let dot_room = 12.0;
    let width = ui
        .available_width()
        .max(2.0_f32.mul_add(pad_x, dot_room + 24.0));
    let max_text_w = (width - 2.0_f32.mul_add(pad_x, dot_room)).max(16.0);
    let galley = layout_truncated_singleline(ui.painter(), name, font, fg, max_text_w);
    let height = (galley.size().y + 6.0).max(24.0);

    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name)
    });

    if ui.is_rect_visible(rect) {
        let bg = if response.is_pointer_button_down_on() {
            tokens.colors.state.pressed
        } else if response.hovered() {
            tokens.colors.state.hover
        } else if selected {
            tokens.colors.accent.selected
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            let cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));
            ui.painter().rect_filled(rect, cr, bg);
        }
        if selected {
            ui.painter().circle_filled(
                egui::pos2(rect.left() + pad_x + 3.5, rect.center().y),
                3.0,
                tokens.colors.accent.accent,
            );
        }
        let text_pos = egui::pos2(
            rect.left() + pad_x + dot_room,
            galley.size().y.mul_add(-0.5, rect.center().y),
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    response
}

fn draw_workspace_switcher_button(
    ui: &mut egui::Ui,
    active_name: &str,
    compact_icon_only: bool,
    height: f32,
    is_open: bool,
) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let em = tokens.typography.body;
    let height = height.max(20.0);
    let icon_side = (height * 0.56).clamp(12.0, 20.0);
    let chevron_side = (height * 0.38).clamp(9.0, 14.0);
    let font = egui::FontId::proportional(em);
    let pad_x = tokens.size.pad_sm + 2.0;
    let gap = tokens.size.gap_sm;
    let max_label_w = (em * 14.0).max(180.0);

    let galley = (!compact_icon_only).then(|| {
        layout_truncated_singleline(
            ui.painter(),
            active_name,
            font.clone(),
            tokens.colors.text.primary,
            max_label_w,
        )
    });
    let width = galley.as_ref().map_or_else(
        || 2.0_f32.mul_add(pad_x, gap.mul_add(0.5, icon_side) + chevron_side),
        |text_galley| {
            2.0_f32.mul_add(
                pad_x,
                icon_side + gap + text_galley.size().x + gap + chevron_side,
            )
        },
    );

    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Choose a Workspace")
    });

    if ui.is_rect_visible(rect) {
        let state = if !enabled {
            SwitcherVisualState::Disabled
        } else if enabled && response.is_pointer_button_down_on() {
            SwitcherVisualState::Pressed
        } else if is_open {
            SwitcherVisualState::Open
        } else if enabled && response.hovered() {
            SwitcherVisualState::Hovered
        } else {
            SwitcherVisualState::Idle
        };
        let (bg, icon_fg, text_fg) = workspace_switcher_colors(&tokens, state);

        let cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        if enabled && response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                cr,
                egui::Stroke::new(1.5, tokens.colors.accent.accent),
                egui::StrokeKind::Inside,
            );
        }

        let icon_box = egui::Rect::from_min_size(
            egui::pos2(
                rect.left() + pad_x,
                icon_side.mul_add(-0.5, rect.center().y),
            ),
            egui::Vec2::splat(icon_side),
        );
        paint_icon(ui.painter(), icon_box, IconId::Layers, icon_fg);

        let chevron_x = galley.map_or_else(
            || gap.mul_add(0.5, icon_box.right()),
            |text_galley| {
                let text_w = text_galley.size().x;
                let text_h = text_galley.size().y;
                let text_pos = egui::pos2(
                    icon_box.right() + gap,
                    text_h.mul_add(-0.5, rect.center().y),
                );
                let paint_galley = layout_truncated_singleline(
                    ui.painter(),
                    active_name,
                    font,
                    text_fg,
                    max_label_w,
                );
                ui.painter().galley(text_pos, paint_galley, text_fg);
                text_pos.x + text_w + gap
            },
        );

        let chevron_box = egui::Rect::from_min_size(
            egui::pos2(chevron_x, chevron_side.mul_add(-0.5, rect.center().y)),
            egui::Vec2::splat(chevron_side),
        );
        paint_icon(ui.painter(), chevron_box, IconId::ChevronDown, icon_fg);
    }

    let tooltip = if compact_icon_only {
        format!("Workspace: {active_name} — Choose a Workspace")
    } else {
        "Choose a Workspace".to_owned()
    };
    response = response.on_hover_text(tooltip);
    response
}

fn render_new_workspace_row(
    popup_ui: &mut egui::Ui,
    presets: &[WorkspacePreset],
    save_edit_w: f32,
    ribbon_state: &mut RibbonState,
    actions: &mut Vec<RibbonAction>,
) {
    let tokens = tokens_from_ctx(popup_ui.ctx());
    Divider::horizontal().show(popup_ui);
    popup_ui.label(egui::RichText::new("New Workspace…").small().weak());
    let save_trimmed = ribbon_state.save_as_name.trim();
    let save_is_dup = preset_name_exists_case_insensitive(presets, save_trimmed, None);
    let can_save = !save_trimmed.is_empty() && !save_is_dup;
    popup_ui.horizontal(|row_ui| {
        let edit = row_ui
            .allocate_ui(
                egui::vec2(save_edit_w, row_ui.spacing().interact_size.y),
                |edit_ui| {
                    TextField::new(
                        "Workspace name",
                        Bind::bound(&mut ribbon_state.save_as_name),
                    )
                    .placeholder("Workspace name…")
                    .submits()
                    .sizing(Sizing::FillWidth)
                    .show(edit_ui)
                },
            )
            .inner;
        let enter_pressed = edit.submitted
            || (edit.response.lost_focus()
                && row_ui.input(|input| input.key_pressed(egui::Key::Enter)));
        let save_resp = Button::new("Save")
            .variant(Variant::PRIMARY)
            .enabled(can_save)
            .show(row_ui)
            .response
            .on_disabled_hover_text(if save_is_dup {
                "A workspace with this name already exists"
            } else {
                "Enter a workspace name"
            });
        if save_resp.clicked() || (enter_pressed && can_save) {
            let name = ribbon_state.save_as_name.trim().to_owned();
            ribbon_state.save_as_name.clear();
            actions.push(RibbonAction::SavePresetAs(name));
            row_ui.close();
        }
    });
    if save_is_dup {
        popup_ui.label(
            egui::RichText::new("Name already exists")
                .small()
                .color(tokens.colors.status.warning),
        );
    }
}

fn render_user_preset_rename_row(
    popup_ui: &mut egui::Ui,
    presets: &[WorkspacePreset],
    preset: &WorkspacePreset,
    rename_edit_w: f32,
    ribbon_state: &mut RibbonState,
    actions: &mut Vec<RibbonAction>,
) {
    let tokens = tokens_from_ctx(popup_ui.ctx());
    let trimmed = ribbon_state.rename_buffer.trim();
    let is_dup = preset_name_exists_case_insensitive(presets, trimmed, Some(&preset.id));
    let can_apply = !trimmed.is_empty() && !is_dup;
    popup_ui.horizontal(|row_ui| {
        let edit = row_ui
            .allocate_ui(
                egui::vec2(rename_edit_w, row_ui.spacing().interact_size.y),
                |edit_ui| {
                    TextField::new("New name", Bind::bound(&mut ribbon_state.rename_buffer))
                        .placeholder("New name…")
                        .submits()
                        .sizing(Sizing::FillWidth)
                        .show(edit_ui)
                },
            )
            .inner;
        if ribbon_state.rename_focus_requested {
            edit.response.request_focus();
            ribbon_state.rename_focus_requested = false;
        }
        let escape_pressed = edit.escaped
            || ((edit.response.has_focus() || edit.response.lost_focus())
                && row_ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                }));
        if escape_pressed {
            ribbon_state.renaming_preset_id = None;
            ribbon_state.rename_buffer.clear();
            return;
        }
        let enter_pressed = edit.submitted
            || (edit.response.lost_focus()
                && row_ui.input(|input| input.key_pressed(egui::Key::Enter)));
        let apply_resp = Button::new("Apply")
            .variant(Variant::PRIMARY)
            .enabled(can_apply)
            .show(row_ui)
            .response
            .on_disabled_hover_text(if is_dup {
                "A workspace with this name already exists"
            } else {
                "Enter a workspace name"
            });
        if apply_resp.clicked() || (enter_pressed && can_apply) {
            let new_name = ribbon_state.rename_buffer.trim().to_owned();
            ribbon_state.renaming_preset_id = None;
            ribbon_state.rename_buffer.clear();
            actions.push(RibbonAction::RenameUserPreset {
                id: preset.id.clone(),
                new_name,
            });
            row_ui.close();
        }
        if Button::new("Cancel")
            .variant(Variant::SECONDARY)
            .show(row_ui)
            .clicked()
        {
            ribbon_state.renaming_preset_id = None;
            ribbon_state.rename_buffer.clear();
        }
    });
    if is_dup {
        popup_ui.label(
            egui::RichText::new("Name already exists")
                .small()
                .color(tokens.colors.status.warning),
        );
    }
}

fn render_user_preset_row(
    popup_ui: &mut egui::Ui,
    preset: &WorkspacePreset,
    selected: bool,
    ribbon_state: &mut RibbonState,
    actions: &mut Vec<RibbonAction>,
) {
    popup_ui.horizontal(|row_ui| {
        row_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |rtl_ui| {
            if Button::new("Delete")
                .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                .show(rtl_ui)
                .clicked()
            {
                if ribbon_state.renaming_preset_id.as_deref() == Some(preset.id.as_str()) {
                    ribbon_state.renaming_preset_id = None;
                    ribbon_state.rename_buffer.clear();
                }
                actions.push(RibbonAction::DeleteUserPreset(preset.id.clone()));
                rtl_ui.close();
            }
            if Button::new("Rename")
                .variant(Variant::SECONDARY)
                .show(rtl_ui)
                .clicked()
            {
                ribbon_state.renaming_preset_id = Some(preset.id.clone());
                ribbon_state.rename_buffer.clone_from(&preset.name);
                ribbon_state.rename_focus_requested = true;
            }
            rtl_ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ltr_ui| {
                if draw_workspace_menu_item(ltr_ui, &preset.name, selected).clicked() {
                    if !selected {
                        actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                    }
                    ltr_ui.close();
                }
            });
        });
    });
}

const fn workspace_switcher_colors(
    tokens: &crate::theme_egui::Tokens,
    state: SwitcherVisualState,
) -> (egui::Color32, egui::Color32, egui::Color32) {
    match state {
        SwitcherVisualState::Disabled => (
            egui::Color32::TRANSPARENT,
            tokens.colors.text.disabled,
            tokens.colors.text.disabled,
        ),
        SwitcherVisualState::Pressed => (
            tokens.colors.state.pressed,
            tokens.colors.text.primary,
            tokens.colors.text.primary,
        ),
        SwitcherVisualState::Open => (
            tokens.colors.accent.selected,
            tokens.colors.accent.accent,
            tokens.colors.accent.accent,
        ),
        SwitcherVisualState::Hovered => (
            tokens.colors.state.hover,
            tokens.colors.text.primary,
            tokens.colors.text.primary,
        ),
        SwitcherVisualState::Idle => (
            egui::Color32::TRANSPARENT,
            tokens.colors.text.muted,
            tokens.colors.text.primary,
        ),
    }
}
