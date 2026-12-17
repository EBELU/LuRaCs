//! Keyboard shortcuts settings section (search/filter, live chord capture, conflict badges).

use eframe::egui;

use super::SettingsDialog;

const fn is_function_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::F1
            | egui::Key::F2
            | egui::Key::F3
            | egui::Key::F4
            | egui::Key::F5
            | egui::Key::F6
            | egui::Key::F7
            | egui::Key::F8
            | egui::Key::F9
            | egui::Key::F10
            | egui::Key::F11
            | egui::Key::F12
    )
}

impl SettingsDialog {
    pub(super) fn render_shortcuts(&mut self, ui: &mut egui::Ui) {
        use luracs_core::command_registry::{CommandCategory, CommandRegistry};
        use luracs_ui_kit::{Badge, BadgeTone};

        let tokens = luracs_ui_kit::theme::tokens_from_ctx(ui.ctx());
        let macos = cfg!(target_os = "macos");
        let mut keymap = luracs_core::Keymap::from_overrides(&self.draft.keybindings);

        // INVARIANT: Capture mode accepts only `Ctrl`/`Alt` chords or `F1`–`F12`
        // (with bare `Escape` canceling and `Backspace`/`Delete` unbinding) so
        // plain alphanumeric keys can never hijack text editing globally.
        if ui.is_enabled()
            && let Some(cmd_id) = self.capturing_command
        {
            let captured = ui.ctx().input_mut(|i| {
                let mut found: Option<(egui::Key, egui::Modifiers)> = None;
                for ev in &i.events {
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
                    i.consume_key(modifiers, key);
                }
                found
            });

            if let Some((key, modifiers)) = captured {
                if key == egui::Key::Escape && modifiers.is_none() {
                    self.capturing_command = None;
                } else if (key == egui::Key::Backspace || key == egui::Key::Delete)
                    && modifiers.is_none()
                {
                    keymap.set_override(cmd_id, None);
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                } else if (modifiers.command || modifiers.alt || is_function_key(key))
                    && let Some(key_name) = crate::app::egui_key_to_chord_name(key)
                    && let Some(chord) = luracs_core::KeyChord::new(
                        modifiers.command,
                        modifiers.alt,
                        modifiers.shift,
                        key_name,
                    )
                    && !keymap.is_reserved(&chord)
                {
                    keymap.set_override(cmd_id, Some(chord));
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                }
            }
        }

        // Top toolbar: lay out Reset All Shortcuts right-to-left first so it never clips,
        // then give the filter TextEdit the remaining width.
        let mut toolbar_interacted = false;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let has_overrides = !keymap.overrides().is_empty();
                let reset_resp =
                    ui.add_enabled(has_overrides, egui::Button::new("Reset All Shortcuts"));
                if reset_resp.clicked() {
                    keymap.reset_all();
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
                let filter_w = ui.available_width().max(80.0);
                let filter_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.shortcut_filter)
                        .desired_width(filter_w)
                        .hint_text("Filter commands or shortcuts…"),
                );
                if filter_resp.gained_focus() || filter_resp.has_focus() {
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
            });
        });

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
                    .is_some_and(|s| s.to_ascii_lowercase().contains(&query));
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

        let narrow = ui.available_width() < 520.0;
        let mut changed = false;
        let mut pill_clicked_this_frame = false;
        let control_cr =
            egui::CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = tokens.size.gap_xs;
            for (row_idx, spec) in filtered.into_iter().enumerate() {
                let effective = keymap.effective_chord(spec.id);
                let is_capturing = self.capturing_command == Some(spec.id);
                let is_overridden = keymap.is_overridden(spec.id);
                let conflicts = effective
                    .as_ref()
                    .map(|c| keymap.conflicts_for(spec.id, c))
                    .unwrap_or_default();

                let row_bg = if row_idx % 2 == 1 {
                    tokens.colors.surface.darker
                } else {
                    egui::Color32::TRANSPARENT
                };

                egui::Frame::NONE
                    .fill(row_bg)
                    .corner_radius(control_cr)
                    .inner_margin(egui::Margin::symmetric(
                        tokens.size.pad_sm as i8,
                        tokens.size.gap_xs as i8,
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let tone = match spec.category {
                            CommandCategory::Panel => BadgeTone::Accent,
                            CommandCategory::Workspace => BadgeTone::Success,
                            _ => BadgeTone::Neutral,
                        };

                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    // 1. Right-side controls first so they never clip off the right edge.
                                    if is_overridden
                                        && ui
                                            .push_id((spec.id, "reset"), |ui| {
                                                ui.small_button("Reset")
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
                                                ui.small_button("×")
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
                                            .map(|id| {
                                                CommandRegistry::find(id).map_or(*id, |s| s.label)
                                            })
                                            .collect();
                                        let tooltip =
                                            format!("Conflicts with: {}", names.join(", "));
                                        Badge::new("Conflict")
                                            .tone(BadgeTone::Warning)
                                            .show(ui)
                                            .on_hover_text(tooltip);
                                    }

                                    let pill_text = if is_capturing {
                                        "Press keys…".to_owned()
                                    } else if let Some(ref chord) = effective {
                                        chord.format_display(macos)
                                    } else {
                                        "Unbound".to_owned()
                                    };
                                    let mut btn = egui::Button::new(
                                        egui::RichText::new(&pill_text).monospace().color(
                                            if is_capturing {
                                                tokens.colors.text.on_accent
                                            } else if effective.is_some() {
                                                tokens.colors.text.primary
                                            } else {
                                                tokens.colors.text.muted
                                            },
                                        ),
                                    );
                                    if is_capturing {
                                        btn = btn.fill(tokens.colors.accent.accent);
                                    }
                                    let resp = ui.push_id(spec.id, |ui| ui.add(btn)).inner;
                                    if resp.clicked() {
                                        pill_clicked_this_frame = true;
                                        self.capturing_command =
                                            if is_capturing { None } else { Some(spec.id) };
                                    }

                                    // 2. Left-side remaining space: truncated command label (+ category badge if wide).
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if !narrow {
                                                Badge::new(spec.category.label())
                                                    .tone(tone)
                                                    .show(ui);
                                            }
                                            ui.add(egui::Label::new(spec.label).truncate())
                                                .on_hover_text(spec.id);
                                        },
                                    );
                                },
                            );
                        });

                        if narrow {
                            ui.horizontal(|ui| {
                                Badge::new(spec.category.label()).tone(tone).show(ui);
                            });
                        }
                    });
            }
        });

        // Cancel capture if the user clicked elsewhere in the UI.
        if self.capturing_command.is_some()
            && !pill_clicked_this_frame
            && !toolbar_interacted
            && ui.input(|i| i.pointer.any_click())
        {
            self.capturing_command = None;
        }

        if changed {
            self.draft.keybindings = keymap.overrides().clone();
        }
    }
}
