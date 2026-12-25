//! Left nuclide/chain browser pane, search bar, and floating filter overlay.

use craft_color_ui::ui::{ColorPopover, PickedColor};
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Checkbox, Radio, RadioGroup};
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32};
use iridium::NuclideId;
use luracs_core::{NuclideLibrary, SpectrumManager};
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::theme_egui::{FromEguiColor as _, color32_to_srgba, srgba_to_color32};

use super::filter::{NuclideFilterOptions, NuclideScope, RowItem, render_filter_selects};
use super::IsotopicsTab;

const ROW_HEIGHT: f32 = 30.0;

impl IsotopicsTab {
    fn render_chain_row(
        &mut self,
        name: &str,
        label: &str,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        let is_checked = self.chain_checked.get(name).copied().unwrap_or(false);
        let mut checked = is_checked;
        let changed = ui
            .horizontal(|row_ui| {
                Checkbox::new(Bind::bound(&mut checked))
                    .label(label.to_owned())
                    .tooltip("Toggle all members of this decay chain")
                    .show(row_ui)
                    .value()
                    .is_some()
            })
            .inner;

        let default_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .accent
            .accent;
        if changed {
            self.chain_checked.insert(name.to_owned(), checked);
            if let Some(members) = spectrum_manager.nuclide_library.decay_chain_ids(name) {
                for id in members {
                    let color = self
                        .nuclide_colors
                        .get(&id)
                        .copied()
                        .unwrap_or(default_color);
                    self.gui_actions
                        .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                            id,
                            show: checked,
                            color: color.to_domain(),
                        });
                }
            }
        }
    }

    fn render_filter_overlay(
        &mut self,
        ctx: &egui::Context,
        anchor: egui::Pos2,
        width: f32,
        nuclide_library: &NuclideLibrary,
        parent_enabled: bool,
    ) {
        if parent_enabled && luracs_egui_kit::chrome::consume_escape(ctx) {
            self.filter_menu_open = false;
            return;
        }

        let prev_options = self.filter_options;
        let mut force_apply = false;
        let mut close_menu = false;

        let viewport_bottom = ctx.input(egui::InputState::viewport_rect).max.y;
        let max_popover_height = (viewport_bottom - anchor.y - 16.0_f32).max(120.0_f32);
        let frame_margin: i8 = 10;
        let frame_inset = f32::from(frame_margin) * 2.0_f32;
        let scroll_max_height = (max_popover_height - frame_inset - 4.0_f32).max(80.0_f32);

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ctx);
        let floating_cr =
            egui::CornerRadius::same(crate::f32_to_u8_clamped(tokens.shape.floating_radius));
        let area_resp = egui::Area::new(egui::Id::unique("isotopics_filter_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .interactable(parent_enabled)
            .show(ctx, |area_ui| {
                area_ui.add_enabled_ui(parent_enabled, |enabled_ui| {
                    egui::Frame::NONE
                        .fill(tokens.colors.surface.panel)
                        .stroke(egui::Stroke::new(
                            tokens.shape.stroke_width,
                            tokens.colors.line.border,
                        ))
                        .corner_radius(floating_cr)
                        .shadow(egui::epaint::Shadow::NONE)
                        .inner_margin(egui::Margin::same(frame_margin))
                        .show(enabled_ui, |frame_ui| {
                            frame_ui.set_width((width - frame_inset).max(180.0_f32));
                            egui::ScrollArea::vertical()
                                .id_salt("isotopics_filter_overlay_scroll")
                                .max_height(scroll_max_height)
                                .show(frame_ui, |scroll_ui| {
                                    self.render_filter_overlay_body(
                                        scroll_ui,
                                        &tokens,
                                        nuclide_library,
                                        prev_options,
                                        &mut force_apply,
                                        &mut close_menu,
                                    );
                                });
                        });
                });
            });

        #[cfg(test)]
        {
            self.last_filter_popover_rect = area_resp.response.rect;
        }
        let _ = &area_resp;

        if force_apply {
            self.update_filter(nuclide_library);
        }
        if close_menu {
            self.filter_menu_open = false;
        }
    }

    fn render_filter_overlay_body(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &luracs_egui_kit::theme_egui::Tokens,
        nuclide_library: &NuclideLibrary,
        prev_options: NuclideFilterOptions,
        force_apply: &mut bool,
        close_menu: &mut bool,
    ) {
        ui.label(
            egui::RichText::new("NUCLIDE FILTERS")
                .small()
                .strong()
                .color(tokens.colors.text.muted),
        );
        ui.add_space(2.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(4.0);

        render_filter_selects(ui, tokens, &mut self.filter_options);

        ui.add_space(6.0);
        Checkbox::new(Bind::bound(&mut self.filter_options.include_isomers))
            .label("Include isomers (m)")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.filter_options.include_chains))
            .label("Include decay chains")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.filter_options.hide_no_emissions))
            .label("Hide nuclides without emissions")
            .show(ui);

        if self.filter_options != prev_options {
            self.update_filter(nuclide_library);
        }

        ui.add_space(6.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(4.0);

        ui.label(
            egui::RichText::new("Matching:")
                .small()
                .color(tokens.colors.text.muted),
        );
        ui.label(egui::RichText::new(format!("{} entries", self.filtered_rows.len())).strong());

        ui.add_space(8.0);
        ui.horizontal(|row_ui| {
            if Button::new("Reset")
                .variant(Variant::SECONDARY)
                .show(row_ui)
                .clicked()
            {
                self.filter_options = NuclideFilterOptions::default();
                self.update_filter(nuclide_library);
            }
            row_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |rtl_ui| {
                if Button::new("Apply")
                    .variant(Variant::PRIMARY)
                    .show(rtl_ui)
                    .clicked()
                {
                    *force_apply = true;
                }
                if Button::new("Close")
                    .variant(Variant::SECONDARY)
                    .show(rtl_ui)
                    .clicked()
                {
                    *close_menu = true;
                }
            });
        });
    }

    fn render_nuclide_color_picker(
        &mut self,
        id: NuclideId,
        display: &str,
        color: &mut Color32,
        ui: &mut egui::Ui,
    ) -> bool {
        let mut picked = self
            .active_color_draft
            .filter(|&(draft_id, _)| draft_id == id)
            .map_or_else(
                || PickedColor::rgb(color32_to_srgba(*color)),
                |(_, draft)| draft,
            );
        let color_out = ui
            .push_id(("nuclide_color", id), |push_ui| {
                ColorPopover::new(format!("{display} color"), Bind::bound(&mut picked))
                    .picker(|picker| picker.alpha(true))
                    .show(push_ui)
            })
            .inner;

        if color_out.open {
            self.active_color_draft = Some((id, picked));
        } else if self
            .active_color_draft
            .is_some_and(|(draft_id, _)| draft_id == id)
        {
            self.active_color_draft = None;
        }

        if color_out.events.is_empty() {
            return false;
        }
        let updated = srgba_to_color32(picked.color);
        if updated == *color {
            return false;
        }
        *color = updated;
        true
    }

    fn render_nuclide_info_button(&mut self, id: NuclideId, ui: &mut egui::Ui) {
        let variant = if self.selected_info == Some(id) {
            Variant::look(Emphasis::Soft, Tone::Accent)
        } else {
            Variant::GHOST
        };
        if Button::new("ⓘ")
            .variant(variant)
            .tooltip("Show details")
            .show(ui)
            .clicked()
        {
            self.selected_info = if self.selected_info == Some(id) {
                None
            } else {
                Some(id)
            };
        }
    }

    pub(super) fn render_nuclide_list_pane(
        &mut self,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        let metrics = UiMetrics::from_ui(ui);
        let list_row_h = (metrics.row_h + 6.0_f32).max(ROW_HEIGHT);
        let row_h = metrics.row_h.max(26.0_f32);
        let filters_active = self.filter_options.is_active();
        let has_selected = !spectrum_manager.nuclide_library.selected().is_empty();

        let (bar_resp, search_changed, toggle_filter_menu, clear_selected) =
            self.render_nuclide_search_bar(ui, row_h, filters_active, has_selected);

        let gap_xs = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .size
            .gap_xs;
        ui.add_space(gap_xs);
        let prev_scope = self.filter_options.scope;
        RadioGroup::new("Nuclide scope", Bind::bound(&mut self.filter_options.scope)).show(
            ui,
            |group_ui, _cx| {
                group_ui.horizontal(|row_ui| {
                    Radio::new(NuclideScope::Common)
                        .label("Common")
                        .show(row_ui);
                    Radio::new(NuclideScope::Extended)
                        .label("Extended")
                        .show(row_ui);
                });
            },
        );
        let scope_changed = self.filter_options.scope != prev_scope;

        if search_changed || scope_changed || self.filter != self.last_filter {
            self.update_filter(&spectrum_manager.nuclide_library);
        }
        if toggle_filter_menu {
            self.filter_menu_open = !self.filter_menu_open;
        }
        if clear_selected {
            let default_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .colors
                .accent
                .accent;
            self.clear_selected_nuclides(spectrum_manager, default_color);
        }

        if self.filter_menu_open {
            let anchor = egui::pos2(
                bar_resp.response.rect.left(),
                bar_resp.response.rect.bottom() + 4.0_f32,
            );
            let popup_w = bar_resp.response.rect.width().max(230.0_f32);
            self.render_filter_overlay(
                ui.ctx(),
                anchor,
                popup_w,
                &spectrum_manager.nuclide_library,
                ui.is_enabled(),
            );
        }

        let gap_sm = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .size
            .gap_sm;
        ui.add_space(gap_sm);
        egui::ScrollArea::vertical()
            .id_salt("isotopics_nuclide_list")
            .auto_shrink([false, false])
            .show_rows(
                ui,
                list_row_h,
                self.filtered_rows.len(),
                |scroll_ui, row_range| {
                    for idx in row_range {
                        let Some(&row_idx) = self.filtered_rows.get(idx) else {
                            continue;
                        };
                        let Some(row) = self.all_rows.get(row_idx).cloned() else {
                            continue;
                        };
                        self.render_row(&row, spectrum_manager, scroll_ui);
                    }
                },
            );
    }

    fn render_nuclide_row(
        &mut self,
        id: NuclideId,
        display: &str,
        emissions_count: usize,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        let is_selected = spectrum_manager.nuclide_library.selected().contains(&id);
        let default_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .accent
            .accent;
        let mut color = self
            .nuclide_colors
            .get(&id)
            .copied()
            .unwrap_or(default_color);
        let mut checked = is_selected;

        let (color_changed, check_changed) = ui
            .horizontal(|row_ui| {
                let color_changed = self.render_nuclide_color_picker(id, display, &mut color, row_ui);
                let check_changed = Checkbox::new(Bind::bound(&mut checked))
                    .label(display.to_owned())
                    .show(row_ui)
                    .value()
                    .is_some();

                self.render_nuclide_info_button(id, row_ui);

                if emissions_count == 0 {
                    row_ui.label(egui::RichText::new("(no emissions)").italics().weak());
                }

                (color_changed, check_changed)
            })
            .inner;

        if color_changed {
            self.nuclide_colors.insert(id, color);
            if is_selected {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                        id,
                        show: true,
                        color: color.to_domain(),
                    });
            }
        }
        if check_changed {
            self.nuclide_colors.insert(id, color);
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                    id,
                    show: checked,
                    color: color.to_domain(),
                });
        }
    }

    fn render_nuclide_search_bar(
        &mut self,
        ui: &mut egui::Ui,
        row_h: f32,
        filters_active: bool,
        has_selected: bool,
    ) -> (egui::InnerResponse<()>, bool, bool, bool) {
        let mut search_changed = false;
        let mut toggle_filter_menu = false;
        let mut clear_selected = false;

        let bar_resp = ui.allocate_ui_with_layout(
            egui::vec2((ui.available_width() - 4.0_f32).max(80.0_f32), row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            |bar_ui| {
                let filter_text = &mut self.filter;
                let filter_menu_open = self.filter_menu_open;
                if has_selected
                    && Button::new("Clear Selected")
                        .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                        .tooltip("Clear selected nuclides")
                        .show(bar_ui)
                        .clicked()
                {
                    clear_selected = true;
                }

                let btn_label = if filter_menu_open { "×" } else { "+" };
                let variant = if filters_active && !filter_menu_open {
                    Variant::look(Emphasis::Soft, Tone::Accent)
                } else {
                    Variant::SECONDARY
                };
                if Button::new(btn_label)
                    .variant(variant)
                    .tooltip("Toggle nuclide filter menu")
                    .show(bar_ui)
                    .clicked()
                {
                    toggle_filter_menu = true;
                }

                let resp = TextField::search("Search nuclides", Bind::bound(filter_text))
                    .placeholder("Search nuclide, element, or keV...")
                    .sizing(Sizing::FillWidth)
                    .show(bar_ui);
                if resp.value().is_some() {
                    search_changed = true;
                }
            },
        );
        (bar_resp, search_changed, toggle_filter_menu, clear_selected)
    }

    fn render_row(&mut self, row: &RowItem, spectrum_manager: &SpectrumManager, ui: &mut egui::Ui) {
        match row {
            RowItem::Nuclide {
                id,
                display,
                emissions_count,
                ..
            } => self.render_nuclide_row(*id, display, *emissions_count, spectrum_manager, ui),
            RowItem::Chain { name, label, .. } => {
                self.render_chain_row(name, label, spectrum_manager, ui);
            }
        }
    }
}
