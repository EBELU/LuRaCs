//! Global keyboard shortcut mapping and key-chord matching for the egui shell.

use eframe::egui;

const fn craft_key_to_egui_key(
    key: luracs_core::keymap::craft_keymap::Key,
) -> Option<egui::Key> {
    use luracs_core::keymap::craft_keymap::Key;

    match key {
        Key::A => Some(egui::Key::A),
        Key::B => Some(egui::Key::B),
        Key::C => Some(egui::Key::C),
        Key::D => Some(egui::Key::D),
        Key::E => Some(egui::Key::E),
        Key::F => Some(egui::Key::F),
        Key::G => Some(egui::Key::G),
        Key::H => Some(egui::Key::H),
        Key::I => Some(egui::Key::I),
        Key::J => Some(egui::Key::J),
        Key::K => Some(egui::Key::K),
        Key::L => Some(egui::Key::L),
        Key::M => Some(egui::Key::M),
        Key::N => Some(egui::Key::N),
        Key::O => Some(egui::Key::O),
        Key::P => Some(egui::Key::P),
        Key::Q => Some(egui::Key::Q),
        Key::R => Some(egui::Key::R),
        Key::S => Some(egui::Key::S),
        Key::T => Some(egui::Key::T),
        Key::U => Some(egui::Key::U),
        Key::V => Some(egui::Key::V),
        Key::W => Some(egui::Key::W),
        Key::X => Some(egui::Key::X),
        Key::Y => Some(egui::Key::Y),
        Key::Z => Some(egui::Key::Z),
        Key::Num0 => Some(egui::Key::Num0),
        Key::Num1 => Some(egui::Key::Num1),
        Key::Num2 => Some(egui::Key::Num2),
        Key::Num3 => Some(egui::Key::Num3),
        Key::Num4 => Some(egui::Key::Num4),
        Key::Num5 => Some(egui::Key::Num5),
        Key::Num6 => Some(egui::Key::Num6),
        Key::Num7 => Some(egui::Key::Num7),
        Key::Num8 => Some(egui::Key::Num8),
        Key::Num9 => Some(egui::Key::Num9),
        Key::F1 => Some(egui::Key::F1),
        Key::F2 => Some(egui::Key::F2),
        Key::F3 => Some(egui::Key::F3),
        Key::F4 => Some(egui::Key::F4),
        Key::F5 => Some(egui::Key::F5),
        Key::F6 => Some(egui::Key::F6),
        Key::F7 => Some(egui::Key::F7),
        Key::F8 => Some(egui::Key::F8),
        Key::F9 => Some(egui::Key::F9),
        Key::F10 => Some(egui::Key::F10),
        Key::F11 => Some(egui::Key::F11),
        Key::F12 => Some(egui::Key::F12),
        Key::Comma => Some(egui::Key::Comma),
        Key::Period => Some(egui::Key::Period),
        Key::Slash => Some(egui::Key::Slash),
        Key::Semicolon => Some(egui::Key::Semicolon),
        Key::Quote => Some(egui::Key::Quote),
        Key::OpenBracket => Some(egui::Key::OpenBracket),
        Key::CloseBracket => Some(egui::Key::CloseBracket),
        Key::Backslash => Some(egui::Key::Backslash),
        Key::Backtick => Some(egui::Key::Backtick),
        Key::Plus => Some(egui::Key::Plus),
        Key::Minus => Some(egui::Key::Minus),
        Key::Equals => Some(egui::Key::Equals),
        Key::Tab => Some(egui::Key::Tab),
        Key::Enter => Some(egui::Key::Enter),
        Key::Space => Some(egui::Key::Space),
        Key::Backspace => Some(egui::Key::Backspace),
        Key::Delete => Some(egui::Key::Delete),
        Key::Insert => Some(egui::Key::Insert),
        Key::Home => Some(egui::Key::Home),
        Key::End => Some(egui::Key::End),
        Key::PageUp => Some(egui::Key::PageUp),
        Key::PageDown => Some(egui::Key::PageDown),
        Key::Up => Some(egui::Key::ArrowUp),
        Key::Down => Some(egui::Key::ArrowDown),
        Key::Left => Some(egui::Key::ArrowLeft),
        Key::Right => Some(egui::Key::ArrowRight),
        _ => None,
    }
}

pub(super) fn consume_exact_chord(ctx: &egui::Context, chord: &luracs_core::KeyChord) -> bool {
    let Some(key) = craft_key_to_egui_key(chord.key()) else {
        return false;
    };
    let mut modifiers = egui::Modifiers::NONE;
    modifiers.command = chord.ctrl();
    modifiers.alt = chord.alt();
    modifiers.shift = chord.shift();
    consume_exact_key(ctx, modifiers, key)
}

fn consume_exact_key(ctx: &egui::Context, modifiers: egui::Modifiers, key: egui::Key) -> bool {
    // INVARIANT: Require exact modifier equality (not egui's subset match) so
    // e.g. `Ctrl+Shift+K` never triggers a `Ctrl+K` binding.
    ctx.input_mut(|i| {
        let has_exact = i.events.iter().any(|ev| {
            matches!(
                ev,
                egui::Event::Key {
                    key: k,
                    pressed: true,
                    modifiers: ev_mods,
                    ..
                } if *k == key
                    && ev_mods.command == modifiers.command
                    && ev_mods.shift == modifiers.shift
                    && ev_mods.alt == modifiers.alt
            )
        });
        has_exact && i.consume_key(modifiers, key)
    })
}

/// Maps an `egui::Key` to its canonical `luracs_core::KeyChord` key name, if supported.
pub const fn egui_key_to_chord_name(key: egui::Key) -> Option<&'static str> {
    match key {
        egui::Key::A => Some("A"),
        egui::Key::B => Some("B"),
        egui::Key::C => Some("C"),
        egui::Key::D => Some("D"),
        egui::Key::E => Some("E"),
        egui::Key::F => Some("F"),
        egui::Key::G => Some("G"),
        egui::Key::H => Some("H"),
        egui::Key::I => Some("I"),
        egui::Key::J => Some("J"),
        egui::Key::K => Some("K"),
        egui::Key::L => Some("L"),
        egui::Key::M => Some("M"),
        egui::Key::N => Some("N"),
        egui::Key::O => Some("O"),
        egui::Key::P => Some("P"),
        egui::Key::Q => Some("Q"),
        egui::Key::R => Some("R"),
        egui::Key::S => Some("S"),
        egui::Key::T => Some("T"),
        egui::Key::U => Some("U"),
        egui::Key::V => Some("V"),
        egui::Key::W => Some("W"),
        egui::Key::X => Some("X"),
        egui::Key::Y => Some("Y"),
        egui::Key::Z => Some("Z"),
        egui::Key::Num0 => Some("0"),
        egui::Key::Num1 => Some("1"),
        egui::Key::Num2 => Some("2"),
        egui::Key::Num3 => Some("3"),
        egui::Key::Num4 => Some("4"),
        egui::Key::Num5 => Some("5"),
        egui::Key::Num6 => Some("6"),
        egui::Key::Num7 => Some("7"),
        egui::Key::Num8 => Some("8"),
        egui::Key::Num9 => Some("9"),
        egui::Key::F1 => Some("F1"),
        egui::Key::F2 => Some("F2"),
        egui::Key::F3 => Some("F3"),
        egui::Key::F4 => Some("F4"),
        egui::Key::F5 => Some("F5"),
        egui::Key::F6 => Some("F6"),
        egui::Key::F7 => Some("F7"),
        egui::Key::F8 => Some("F8"),
        egui::Key::F9 => Some("F9"),
        egui::Key::F10 => Some("F10"),
        egui::Key::F11 => Some("F11"),
        egui::Key::F12 => Some("F12"),
        egui::Key::Comma => Some(","),
        egui::Key::Period => Some("."),
        egui::Key::Slash => Some("/"),
        egui::Key::Semicolon => Some(";"),
        egui::Key::Quote => Some("'"),
        egui::Key::OpenBracket => Some("["),
        egui::Key::CloseBracket => Some("]"),
        egui::Key::Backslash => Some("\\"),
        egui::Key::Backtick => Some("`"),
        egui::Key::Plus => Some("Plus"),
        egui::Key::Minus => Some("Minus"),
        egui::Key::Equals => Some("="),
        egui::Key::Tab => Some("Tab"),
        egui::Key::Enter => Some("Enter"),
        egui::Key::Space => Some("Space"),
        egui::Key::Backspace => Some("Backspace"),
        egui::Key::Delete => Some("Delete"),
        egui::Key::Insert => Some("Insert"),
        egui::Key::Home => Some("Home"),
        egui::Key::End => Some("End"),
        egui::Key::PageUp => Some("PageUp"),
        egui::Key::PageDown => Some("PageDown"),
        egui::Key::ArrowUp => Some("ArrowUp"),
        egui::Key::ArrowDown => Some("ArrowDown"),
        egui::Key::ArrowLeft => Some("ArrowLeft"),
        egui::Key::ArrowRight => Some("ArrowRight"),
        _ => None,
    }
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
