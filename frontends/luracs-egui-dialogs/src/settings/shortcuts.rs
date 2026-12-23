//! Keyboard shortcuts settings section (search/filter, live chord capture, conflict badges).

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::Badge;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use luracs_core::command_registry::{CommandCategory, CommandRegistry, CommandSpec};

use super::{SettingsDialog, f32_to_i8_clamped, f32_to_u8_clamped};

impl SettingsDialog {
    fn handle_shortcut_capture(&mut self, ui: &egui::Ui, keymap: &mut luracs_core::Keymap) {
        // INVARIANT: Capture mode accepts only `Ctrl`/`Alt` chords or `F1`–`F12`
        // (with bare `Escape` canceling and `Backspace`/`Delete` unbinding) so
        // plain alphanumeric keys can never hijack text editing globally.
        let Some(cmd_id) = self.capturing_command else {
            return;
        };
        if !ui.is_enabled() {
            return;
        }
        let captured = ui.ctx().input_mut(|input| {
            let mut found: Option<(egui::Key, egui::Modifiers)> = None;
            for ev in &input.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    found = Some((*key, *modifiers));
                    break;
                }
            }
            if let Some((key, modifiers)) = found {
                input.consume_key(modifiers, key);
            }
            found
        });

        let Some((key, modifiers)) = captured else {
            return;
        };
        if key == egui::Key::Escape && modifiers.is_none() {
            self.capturing_command = None;
        } else if (key == egui::Key::Backspace || key == egui::Key::Delete) && modifiers.is_none() {
            keymap.set_override(cmd_id, None);
            self.draft.keybindings = keymap.overrides().clone();
            self.capturing_command = None;
        } else if let Some(chord) =
            luracs_egui_kit::egui_event_to_key_chord(ui.ctx(), key, &modifiers)
            && (chord.ctrl() || chord.alt() || chord.is_function_key())
            && !keymap.is_reserved(&chord)
        {
            keymap.set_override(cmd_id, Some(chord));
            self.draft.keybindings = keymap.overrides().clone();
            self.capturing_command = None;
        }
    }

    fn render_shortcut_row(
        &mut self,
        ui: &mut egui::Ui,
        spec: &CommandSpec,
        row_idx: usize,
        narrow: bool,
        macos: bool,
        keymap: &mut luracs_core::Keymap,
    ) -> (bool, bool) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let control_cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));

        let row_bg = if row_idx % 2 == 1 {
            tokens.colors.surface.darker
        } else {
            egui::Color32::TRANSPARENT
        };

        let mut changed = false;
        let mut pill_clicked = false;

        egui::Frame::NONE
            .fill(row_bg)
            .corner_radius(control_cr)
            .inner_margin(egui::Margin::symmetric(
                f32_to_i8_clamped(tokens.size.pad_sm),
                f32_to_i8_clamped(tokens.size.gap_xs),
            ))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let tone = match spec.category {
                    CommandCategory::Panel => Tone::Accent,
                    CommandCategory::Workspace => Tone::Good,
                    CommandCategory::File
                    | CommandCategory::View
                    | CommandCategory::Detector
                    | CommandCategory::Devices
                    | CommandCategory::GammaTools
                    | CommandCategory::Tools
                    | CommandCategory::Options
                    | CommandCategory::Help => Tone::Neutral,
                };

                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (row_changed, row_pill_clicked) =
                            self.render_shortcut_row_controls(ui, spec, macos, keymap);
                        changed |= row_changed;
                        pill_clicked |= row_pill_clicked;

                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if !narrow {
                                Badge::new(spec.category.label())
                                    .variant(Variant::look(Emphasis::Soft, tone))
                                    .show(ui);
                            }
                            ui.add(egui::Label::new(spec.label).truncate())
                                .on_hover_text(spec.id);
                        });
                    });
                });

                if narrow {
                    ui.horizontal(|ui| {
                        Badge::new(spec.category.label())
                            .variant(Variant::look(Emphasis::Soft, tone))
                            .show(ui);
                    });
                }
            });

        (changed, pill_clicked)
    }

    fn render_shortcut_row_controls(
        &mut self,
        ui: &mut egui::Ui,
        spec: &CommandSpec,
        macos: bool,
        keymap: &mut luracs_core::Keymap,
    ) -> (bool, bool) {
        let effective = keymap.effective_chord(spec.id);
        let is_capturing = self.capturing_command == Some(spec.id);
        let is_overridden = keymap.is_overridden(spec.id);
        let conflicts = effective
            .as_ref()
            .map_or_default(|chord| keymap.conflicts_for(spec.id, chord));

        let mut changed = false;
        let mut pill_clicked = false;

        if is_overridden
            && ui
                .push_id((spec.id, "reset"), |ui| {
                    Button::new("Reset").variant(Variant::SECONDARY).show(ui)
                })
                .inner
                .clicked()
        {
            keymap.reset_command(spec.id);
            self.capturing_command = None;
            changed = true;
        }
        if effective.is_some()
            && ui
                .push_id((spec.id, "unbind"), |ui| {
                    Button::new("×")
                        .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                        .show(ui)
                        .response
                        .on_hover_text("Unbind shortcut")
                })
                .inner
                .clicked()
        {
            keymap.set_override(spec.id, None);
            self.capturing_command = None;
            changed = true;
        }
        if !conflicts.is_empty() {
            let names: Vec<&str> = conflicts
                .iter()
                .map(|id| CommandRegistry::find(id).map_or(*id, |entry| entry.label))
                .collect();
            let tooltip = format!("Conflicts with: {}", names.join(", "));
            Badge::new("Conflict")
                .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                .show(ui)
                .on_hover_text(tooltip);
        }

        let pill_text = if is_capturing {
            "Press keys…".to_owned()
        } else if let Some(chord) = &effective {
            chord.format_display(macos)
        } else {
            "Unbound".to_owned()
        };
        let pill_variant = if is_capturing {
            Variant::PRIMARY
        } else if effective.is_some() {
            Variant::SECONDARY
        } else {
            Variant::GHOST
        };
        let resp = ui
            .push_id(spec.id, |ui| {
                Button::new(pill_text).variant(pill_variant).show(ui)
            })
            .inner;
        if resp.clicked() {
            pill_clicked = true;
            self.capturing_command = if is_capturing { None } else { Some(spec.id) };
        }

        (changed, pill_clicked)
    }

    pub(super) fn render_shortcuts(&mut self, ui: &mut egui::Ui) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let platform = craft_keymap::egui::platform(ui.ctx());
        let macos = platform.is_mac();
        let mut keymap = luracs_core::Keymap::from_overrides(&self.draft.keybindings);

        self.handle_shortcut_capture(ui, &mut keymap);
        let toolbar_interacted = self.render_shortcuts_toolbar(ui, &mut keymap);

        if self.capturing_command.is_some() {
            ui.add_space(tokens.size.gap_xs);
            ui.label(
                egui::RichText::new(
                    "Press Ctrl/Alt + key or F1–F12 (Esc to cancel, Backspace to unbind)",
                )
                .small()
                .color(tokens.colors.accent.accent),
            );
        }

        ui.add_space(tokens.size.gap_sm);

        let query = self.shortcut_filter.trim().to_ascii_lowercase();
        let filtered: Vec<_> = CommandRegistry::all()
            .iter()
            .filter(|spec| {
                if query.is_empty() {
                    return true;
                }
                let label_match = spec.label.to_ascii_lowercase().contains(&query);
                let id_match = spec.id.to_ascii_lowercase().contains(&query);
                let cat_match = spec.category.label().to_ascii_lowercase().contains(&query);
                let chord_match = keymap
                    .effective_label(spec.id, macos)
                    .is_some_and(|chord_lbl| chord_lbl.to_ascii_lowercase().contains(&query));
                label_match || id_match || cat_match || chord_match
            })
            .collect();

        if filtered.is_empty() {
            ui.label(
                egui::RichText::new("No commands match the current filter.")
                    .color(tokens.colors.text.muted)
                    .italics(),
            );
            return;
        }

        let narrow = ui.available_width() < 520.0_f32;
        let mut changed = false;
        let mut pill_clicked_this_frame = false;

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = tokens.size.gap_xs;
            for (row_idx, spec) in filtered.into_iter().enumerate() {
                let (row_changed, pill_clicked) =
                    self.render_shortcut_row(ui, spec, row_idx, narrow, macos, &mut keymap);
                changed |= row_changed;
                pill_clicked_this_frame |= pill_clicked;
            }
        });

        // Cancel capture if the user clicked elsewhere in the UI.
        if self.capturing_command.is_some()
            && !pill_clicked_this_frame
            && !toolbar_interacted
            && ui.input(|input| input.pointer.any_click())
        {
            self.capturing_command = None;
        }

        if changed {
            self.draft.keybindings = keymap.overrides().clone();
        }
    }

    fn render_shortcuts_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        keymap: &mut luracs_core::Keymap,
    ) -> bool {
        // Lay out Reset All Shortcuts right-to-left first so it never clips,
        // then give the filter TextField the remaining width.
        let mut toolbar_interacted = false;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let has_overrides = !keymap.overrides().is_empty();
                let reset_resp = Button::new("Reset All Shortcuts")
                    .variant(Variant::SECONDARY)
                    .enabled(has_overrides)
                    .show(ui);
                if reset_resp.clicked() {
                    keymap.reset_all();
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
                let filter_w = ui.available_width().max(80.0_f32);
                let filter_resp = ui
                    .allocate_ui(egui::vec2(filter_w, ui.spacing().interact_size.y), |ui| {
                        TextField::search(
                            "Filter shortcuts",
                            Bind::bound(&mut self.shortcut_filter),
                        )
                        .placeholder("Filter commands or shortcuts…")
                        .sizing(Sizing::FillWidth)
                        .show(ui)
                    })
                    .inner
                    .response;
                if filter_resp.gained_focus() || filter_resp.has_focus() {
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
            });
        });
        toolbar_interacted
    }
}
