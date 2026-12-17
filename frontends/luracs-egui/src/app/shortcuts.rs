//! Global keyboard shortcut mapping and key-chord matching for the egui shell.

use eframe::egui;

fn chord_name_to_egui_key(name: &str) -> Option<egui::Key> {
    match name {
        "A" => Some(egui::Key::A),
        "B" => Some(egui::Key::B),
        "C" => Some(egui::Key::C),
        "D" => Some(egui::Key::D),
        "E" => Some(egui::Key::E),
        "F" => Some(egui::Key::F),
        "G" => Some(egui::Key::G),
        "H" => Some(egui::Key::H),
        "I" => Some(egui::Key::I),
        "J" => Some(egui::Key::J),
        "K" => Some(egui::Key::K),
        "L" => Some(egui::Key::L),
        "M" => Some(egui::Key::M),
        "N" => Some(egui::Key::N),
        "O" => Some(egui::Key::O),
        "P" => Some(egui::Key::P),
        "Q" => Some(egui::Key::Q),
        "R" => Some(egui::Key::R),
        "S" => Some(egui::Key::S),
        "T" => Some(egui::Key::T),
        "U" => Some(egui::Key::U),
        "V" => Some(egui::Key::V),
        "W" => Some(egui::Key::W),
        "X" => Some(egui::Key::X),
        "Y" => Some(egui::Key::Y),
        "Z" => Some(egui::Key::Z),
        "0" => Some(egui::Key::Num0),
        "1" => Some(egui::Key::Num1),
        "2" => Some(egui::Key::Num2),
        "3" => Some(egui::Key::Num3),
        "4" => Some(egui::Key::Num4),
        "5" => Some(egui::Key::Num5),
        "6" => Some(egui::Key::Num6),
        "7" => Some(egui::Key::Num7),
        "8" => Some(egui::Key::Num8),
        "9" => Some(egui::Key::Num9),
        "F1" => Some(egui::Key::F1),
        "F2" => Some(egui::Key::F2),
        "F3" => Some(egui::Key::F3),
        "F4" => Some(egui::Key::F4),
        "F5" => Some(egui::Key::F5),
        "F6" => Some(egui::Key::F6),
        "F7" => Some(egui::Key::F7),
        "F8" => Some(egui::Key::F8),
        "F9" => Some(egui::Key::F9),
        "F10" => Some(egui::Key::F10),
        "F11" => Some(egui::Key::F11),
        "F12" => Some(egui::Key::F12),
        "," => Some(egui::Key::Comma),
        "." => Some(egui::Key::Period),
        "/" => Some(egui::Key::Slash),
        ";" => Some(egui::Key::Semicolon),
        "'" => Some(egui::Key::Quote),
        "[" => Some(egui::Key::OpenBracket),
        "]" => Some(egui::Key::CloseBracket),
        "\\" => Some(egui::Key::Backslash),
        "`" => Some(egui::Key::Backtick),
        "Plus" => Some(egui::Key::Plus),
        "Minus" => Some(egui::Key::Minus),
        "=" => Some(egui::Key::Equals),
        "Tab" => Some(egui::Key::Tab),
        "Enter" => Some(egui::Key::Enter),
        "Space" => Some(egui::Key::Space),
        "Backspace" => Some(egui::Key::Backspace),
        "Delete" => Some(egui::Key::Delete),
        "Insert" => Some(egui::Key::Insert),
        "Home" => Some(egui::Key::Home),
        "End" => Some(egui::Key::End),
        "PageUp" => Some(egui::Key::PageUp),
        "PageDown" => Some(egui::Key::PageDown),
        "ArrowUp" => Some(egui::Key::ArrowUp),
        "ArrowDown" => Some(egui::Key::ArrowDown),
        "ArrowLeft" => Some(egui::Key::ArrowLeft),
        "ArrowRight" => Some(egui::Key::ArrowRight),
        _ => None,
    }
}

pub(super) fn consume_exact_chord(ctx: &egui::Context, chord: &luracs_core::KeyChord) -> bool {
    let Some(key) = chord_name_to_egui_key(&chord.key) else {
        return false;
    };
    let mut modifiers = egui::Modifiers::NONE;
    modifiers.command = chord.ctrl;
    modifiers.alt = chord.alt;
    modifiers.shift = chord.shift;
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

pub(super) fn is_chord_function_key(chord: &luracs_core::KeyChord) -> bool {
    matches!(
        chord.key.as_str(),
        "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F9" | "F10" | "F11" | "F12"
    )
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
