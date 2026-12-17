//! Global keyboard shortcut mapping and key-chord matching for the egui shell,
//! powered by [`craft_keymap::egui`].

use craft_keymap::{Chord, Key, Mods};
use eframe::egui;

pub(super) fn consume_exact_chord(ctx: &egui::Context, chord: &luracs_core::KeyChord) -> bool {
    let platform = craft_keymap::egui::platform(ctx);
    let craft_chord = chord.as_craft();
    // INVARIANT: Require exact chord/modifier matching via `craft_keymap::egui::matches`
    // (not egui's subset match) so e.g. `Ctrl+Shift+K` never triggers a `Ctrl+K` binding.
    ctx.input_mut(|i| {
        let matched = i.events.iter().find_map(|ev| {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            else {
                return None;
            };
            craft_keymap::egui::matches(&craft_chord, *key, modifiers, platform)
                .then_some((*modifiers, *key))
        });
        matched.is_some_and(|(mods, key)| i.consume_key(mods, key))
    })
}

/// Converts an `egui` key press and modifier set into a canonical [`luracs_core::KeyChord`]
/// using [`craft_keymap::egui`].
pub fn egui_event_to_key_chord(
    ctx: &egui::Context,
    key: egui::Key,
    modifiers: &egui::Modifiers,
) -> Option<luracs_core::KeyChord> {
    let platform = craft_keymap::egui::platform(ctx);
    let craft_key = Key::from_egui(key)?;
    let mods = Mods::from_egui(modifiers, platform);
    luracs_core::KeyChord::from_craft(Chord::new(mods, craft_key))
}

/// Maps an `egui::Key` to its canonical `luracs_core::KeyChord` key name via [`craft_keymap::Key::from_egui`].
#[must_use]
pub fn egui_key_to_chord_name(key: egui::Key) -> Option<&'static str> {
    let craft_key = Key::from_egui(key)?;
    (craft_key != Key::Escape).then(|| craft_key.name())
}

pub(super) const fn is_chord_function_key(chord: &luracs_core::KeyChord) -> bool {
    chord.is_function_key()
}

pub(super) fn poll_global_shortcut_command_id(
    ctx: &egui::Context,
    keymap: &luracs_core::Keymap,
    availability: &luracs_core::command_registry::AvailabilityContext,
) -> Option<&'static str> {
    use luracs_core::command_registry::CommandRegistry;

    // INVARIANT: Check user-overridden bindings before unedited defaults so an
    // explicit override wins on chord collision; `options.command_palette.open`
    // is handled earlier because it may toggle even while the palette is open.
    for overridden_pass in [true, false] {
        for spec in CommandRegistry::all() {
            if spec.id == "options.command_palette.open" {
                continue;
            }
            if keymap.is_overridden(spec.id) != overridden_pass {
                continue;
            }
            if !CommandRegistry::is_enabled(spec, availability) {
                continue;
            }
            if let Some(chord) = keymap.effective_chord(spec.id)
                && consume_exact_chord(ctx, &chord)
            {
                return Some(spec.id);
            }
        }
    }
    None
}
