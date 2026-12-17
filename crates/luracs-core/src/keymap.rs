//! Persisted, remappable keyboard shortcut engine backed by [`CommandRegistry`].
//!
//! User overrides are stored as a sparse `BTreeMap<String, String>` in `settings.json`:
//! an absent key inherits the [`CommandRegistry`] default, `""` explicitly unbinds a
//! command, and any non-empty canonical chord string overrides it. Redundant overrides
//! matching the default are pruned on write.

use std::collections::BTreeMap;
use std::fmt;

use crate::command_registry::CommandRegistry;

/// Canonical keyboard shortcut chord (`Ctrl`/`Cmd`, `Alt`, `Shift` + key).
///
/// # Examples
///
/// ```
/// use luracs_core::KeyChord;
///
/// let chord = KeyChord::parse("shift+ctrl+o").unwrap();
/// assert_eq!(chord.format_canonical(), "Ctrl+Shift+O");
/// assert_eq!(chord.format_display(true), "⌘⇧O");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord {
    /// `Ctrl` on Linux/Windows, `Cmd` (`⌘`) on macOS.
    pub ctrl: bool,
    /// `Alt` on Linux/Windows, `Option` (`⌥`) on macOS.
    pub alt: bool,
    /// `Shift` (`⇧`) modifier.
    pub shift: bool,
    /// Canonical key name (e.g. `"O"`, `"F1"`, `","`, `"Tab"`, `"Plus"`).
    pub key: String,
}

/// Active keymap combining [`CommandRegistry`] defaults with sparse user overrides.
///
/// # Examples
///
/// ```
/// use luracs_core::{KeyChord, Keymap};
///
/// let mut km = Keymap::new();
/// let custom = KeyChord::parse("Ctrl+Shift+O").unwrap();
/// km.set_override("file.import", Some(custom.clone()));
/// assert_eq!(km.effective_chord("file.import"), Some(custom.clone()));
/// assert_eq!(km.conflicts_for("file.exit", &custom), vec!["file.import"]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    defaults: BTreeMap<&'static str, KeyChord>,
    overrides: BTreeMap<String, String>,
}

/// Canonicalizes a single key token into a stable key name.
///
/// Returns `None` for empty, unrecognized, or reserved keys (such as `Escape`).
#[must_use]
pub fn canonicalize_key(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // INVARIANT: `Escape` is intentionally omitted so modals and the command palette
    // can always rely on it as an unbindable cancel key.
    match trimmed.to_ascii_lowercase().as_str() {
        // Letters
        "a" => Some("A"),
        "b" => Some("B"),
        "c" => Some("C"),
        "d" => Some("D"),
        "e" => Some("E"),
        "f" => Some("F"),
        "g" => Some("G"),
        "h" => Some("H"),
        "i" => Some("I"),
        "j" => Some("J"),
        "k" => Some("K"),
        "l" => Some("L"),
        "m" => Some("M"),
        "n" => Some("N"),
        "o" => Some("O"),
        "p" => Some("P"),
        "q" => Some("Q"),
        "r" => Some("R"),
        "s" => Some("S"),
        "t" => Some("T"),
        "u" => Some("U"),
        "v" => Some("V"),
        "w" => Some("W"),
        "x" => Some("X"),
        "y" => Some("Y"),
        "z" => Some("Z"),
        // Digits
        "0" | "num0" => Some("0"),
        "1" | "num1" => Some("1"),
        "2" | "num2" => Some("2"),
        "3" | "num3" => Some("3"),
        "4" | "num4" => Some("4"),
        "5" | "num5" => Some("5"),
        "6" | "num6" => Some("6"),
        "7" | "num7" => Some("7"),
        "8" | "num8" => Some("8"),
        "9" | "num9" => Some("9"),
        // Function keys
        "f1" => Some("F1"),
        "f2" => Some("F2"),
        "f3" => Some("F3"),
        "f4" => Some("F4"),
        "f5" => Some("F5"),
        "f6" => Some("F6"),
        "f7" => Some("F7"),
        "f8" => Some("F8"),
        "f9" => Some("F9"),
        "f10" => Some("F10"),
        "f11" => Some("F11"),
        "f12" => Some("F12"),
        // Punctuation & symbols
        "," | "comma" => Some(","),
        "." | "period" => Some("."),
        "/" | "slash" => Some("/"),
        ";" | "semicolon" => Some(";"),
        "'" | "quote" => Some("'"),
        "[" | "openbracket" | "leftbracket" => Some("["),
        "]" | "closebracket" | "rightbracket" => Some("]"),
        "\\" | "backslash" => Some("\\"),
        "`" | "backtick" | "grave" => Some("`"),
        "+" | "plus" => Some("Plus"),
        "-" | "minus" => Some("Minus"),
        "=" | "equals" => Some("="),
        // Navigation & editing
        "tab" => Some("Tab"),
        "enter" | "return" => Some("Enter"),
        "space" | "spacebar" => Some("Space"),
        "backspace" => Some("Backspace"),
        "delete" | "del" => Some("Delete"),
        "insert" | "ins" => Some("Insert"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" | "pgup" => Some("PageUp"),
        "pagedown" | "pgdn" => Some("PageDown"),
        "arrowup" | "up" => Some("ArrowUp"),
        "arrowdown" | "down" => Some("ArrowDown"),
        "arrowleft" | "left" => Some("ArrowLeft"),
        "arrowright" | "right" => Some("ArrowRight"),
        _ => None,
    }
}

impl KeyChord {
    /// Formats the chord in canonical persistence form (`Ctrl+Alt+Shift+<Key>`).
    #[must_use]
    pub fn format_canonical(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// Formats the chord for UI display (`⌘`/`⌥`/`⇧` on macOS, `Ctrl+`/`Alt+`/`Shift+` elsewhere).
    #[must_use]
    pub fn format_display(&self, macos: bool) -> String {
        if !macos {
            return self.format_canonical();
        }
        let mut out = String::new();
        if self.ctrl {
            out.push('⌘');
        }
        if self.alt {
            out.push('⌥');
        }
        if self.shift {
            out.push('⇧');
        }
        out.push_str(&self.key);
        out
    }

    /// Constructs a canonical [`KeyChord`] from modifiers and a key name.
    ///
    /// Returns `None` if `key` is not a supported key name.
    #[must_use]
    pub fn new(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<Self> {
        let canonical_key = canonicalize_key(key)?;
        Some(Self {
            ctrl,
            alt,
            shift,
            key: canonical_key.to_owned(),
        })
    }

    /// Parses a chord string such as `"Ctrl+O"`, `"Ctrl+Shift+P"`, `"F1"`,
    /// `"Ctrl+,"`, `"Alt+1"`, or `"Cmd+K"` case-insensitively.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }

        // INVARIANT: Accept `"+"` and `"<mods>++"` for the literal `'+'` key while rejecting
        // empty/dangling segments (`"++"`, `"Ctrl+"`, `"+A"`, `"Ctrl++A"`) and duplicate modifiers.
        let (mod_part, key_token) = if trimmed == "+" {
            (None, "+")
        } else if let Some(prefix) = trimmed.strip_suffix("++") {
            let prefix = prefix.trim();
            if prefix.is_empty() {
                return None;
            }
            (Some(prefix), "+")
        } else if trimmed.ends_with('+') || trimmed.starts_with('+') {
            return None;
        } else if let Some(last_plus) = trimmed.rfind('+') {
            let prefix = trimmed[..last_plus].trim();
            let tail = trimmed[last_plus + 1..].trim();
            if prefix.is_empty() || tail.is_empty() {
                return None;
            }
            (Some(prefix), tail)
        } else {
            (None, trimmed)
        };

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;

        if let Some(mods) = mod_part {
            for raw_mod in mods.split('+') {
                let part = raw_mod.trim();
                if part.is_empty() {
                    return None;
                }
                match part.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" | "cmd" | "command" | "meta" | "super" | "⌘" => {
                        if ctrl {
                            return None;
                        }
                        ctrl = true;
                    }
                    "alt" | "option" | "opt" | "⌥" => {
                        if alt {
                            return None;
                        }
                        alt = true;
                    }
                    "shift" | "⇧" => {
                        if shift {
                            return None;
                        }
                        shift = true;
                    }
                    _ => return None,
                }
            }
        }

        let key = canonicalize_key(key_token)?;
        Some(Self {
            ctrl,
            alt,
            shift,
            key: key.to_owned(),
        })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_canonical())
    }
}

impl Keymap {
    /// Returns all *other* command IDs currently bound to `chord`.
    #[must_use]
    pub fn conflicts_for(&self, command_id: &str, chord: &KeyChord) -> Vec<&'static str> {
        CommandRegistry::all()
            .iter()
            .filter(|spec| spec.id != command_id)
            .filter(|spec| self.effective_chord(spec.id).as_ref() == Some(chord))
            .map(|spec| spec.id)
            .collect()
    }

    /// Returns the built-in default [`KeyChord`] for `command_id`, if any.
    #[must_use]
    pub fn default_chord(&self, command_id: &str) -> Option<KeyChord> {
        self.defaults.get(command_id).cloned()
    }

    /// Returns the effective [`KeyChord`] for `command_id` after applying overrides.
    #[must_use]
    pub fn effective_chord(&self, command_id: &str) -> Option<KeyChord> {
        self.overrides.get(command_id).map_or_else(
            || self.default_chord(command_id),
            |raw| {
                if raw.is_empty() {
                    None
                } else {
                    KeyChord::parse(raw)
                }
            },
        )
    }

    /// Returns the formatted display label for `command_id`'s effective shortcut.
    #[must_use]
    pub fn effective_label(&self, command_id: &str, macos: bool) -> Option<String> {
        self.effective_chord(command_id)
            .map(|c| c.format_display(macos))
    }

    /// Builds a keymap from [`CommandRegistry`] defaults plus persisted `overrides`.
    ///
    /// Unknown command IDs, invalid chords, and redundant overrides matching the default
    /// are normalized away.
    #[must_use]
    pub fn from_overrides(overrides: &BTreeMap<String, String>) -> Self {
        let mut map = Self::new();
        // NOTE: Silently drop unknown IDs and unparseable chords so stale `settings.json`
        // entries from older versions never break startup.
        for (cmd_id, raw) in overrides {
            if CommandRegistry::find(cmd_id).is_none() {
                continue;
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                map.set_override(cmd_id, None);
            } else if let Some(chord) = KeyChord::parse(trimmed) {
                map.set_override(cmd_id, Some(chord));
            }
        }
        map
    }

    /// Returns `true` if `command_id` has an active user override (including explicit unbind).
    #[must_use]
    pub fn is_overridden(&self, command_id: &str) -> bool {
        self.overrides.contains_key(command_id)
    }

    /// Builds a keymap with [`CommandRegistry`] defaults and no user overrides.
    #[must_use]
    pub fn new() -> Self {
        let mut defaults = BTreeMap::new();
        for spec in CommandRegistry::all() {
            if let Some(shortcut) = spec.shortcut
                && let Some(chord) = KeyChord::parse(shortcut)
            {
                defaults.insert(spec.id, chord);
            }
        }
        Self {
            defaults,
            overrides: BTreeMap::new(),
        }
    }

    /// Returns the sparse persisted overrides map.
    #[must_use]
    pub const fn overrides(&self) -> &BTreeMap<String, String> {
        &self.overrides
    }

    /// Resets all commands back to their built-in defaults.
    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }

    /// Resets `command_id` back to its built-in default shortcut.
    pub fn reset_command(&mut self, command_id: &str) {
        self.overrides.remove(command_id);
    }

    /// Overrides `command_id` to `chord` (`None` explicitly unbinds).
    ///
    /// If `chord` matches the command's built-in default, any override entry is removed.
    pub fn set_override(&mut self, command_id: &str, chord: Option<KeyChord>) {
        // INVARIANT: `overrides` stays sparse — entries equal to the built-in default are
        // removed, and `""` encodes an explicit unbind of a command that has a default.
        if self.default_chord(command_id) == chord {
            self.overrides.remove(command_id);
            return;
        }
        match chord {
            Some(c) => {
                self.overrides
                    .insert(command_id.to_owned(), c.format_canonical());
            }
            None => {
                self.overrides.insert(command_id.to_owned(), String::new());
            }
        }
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_chord_parse_format_and_roundtrip() {
        let cases = [
            ("Ctrl+O", "Ctrl+O", "⌘O"),
            ("ctrl+shift+p", "Ctrl+Shift+P", "⌘⇧P"),
            ("Shift+Ctrl+Alt+k", "Ctrl+Alt+Shift+K", "⌘⌥⇧K"),
            ("F1", "F1", "F1"),
            ("Ctrl+,", "Ctrl+,", "⌘,"),
            ("Alt+1", "Alt+1", "⌥1"),
            ("Cmd+Delete", "Ctrl+Delete", "⌘Delete"),
            ("Ctrl++", "Ctrl+Plus", "⌘Plus"),
            ("+", "Plus", "Plus"),
            ("Ctrl+Plus", "Ctrl+Plus", "⌘Plus"),
            ("Ctrl+Minus", "Ctrl+Minus", "⌘Minus"),
            ("Ctrl+Tab", "Ctrl+Tab", "⌘Tab"),
        ];

        for (raw, canonical, macos) in cases {
            let chord = KeyChord::parse(raw).unwrap_or_else(|| panic!("should parse {raw:?}"));
            assert_eq!(chord.format_canonical(), canonical);
            assert_eq!(chord.format_display(false), canonical);
            assert_eq!(chord.format_display(true), macos);
            assert_eq!(KeyChord::parse(&chord.format_canonical()), Some(chord));
        }

        // Invalid & malformed inputs (including reserved Escape, trailing/empty `+`, duplicate modifiers)
        for bad in [
            "",
            "   ",
            "Ctrl",
            "Ctrl+Shift",
            "Ctrl+UnknownKey",
            "O+Ctrl",
            "Ctrl+",
            "Ctrl+ ",
            "++",
            "+A",
            "Ctrl++A",
            "Ctrl+Ctrl+O",
            "Cmd+Ctrl+O",
            "Alt+Option+1",
            "Shift+Shift+F1",
            "Escape",
            "esc",
            "Ctrl+Escape",
        ] {
            assert_eq!(KeyChord::parse(bad), None, "expected {bad:?} to fail parse");
        }
    }

    #[test]
    fn keymap_defaults_overrides_unbind_conflicts_and_reset() {
        let mut km = Keymap::new();

        // Defaults from CommandRegistry
        assert_eq!(km.default_chord("file.import"), KeyChord::parse("Ctrl+O"));
        assert_eq!(
            km.effective_label("file.import", false).as_deref(),
            Some("Ctrl+O")
        );
        assert_eq!(
            km.effective_label("file.import", true).as_deref(),
            Some("⌘O")
        );
        assert!(!km.is_overridden("file.import"));
        assert!(km.overrides().is_empty());

        // Remap file.import to Ctrl+Shift+I
        let new_chord = KeyChord::parse("Ctrl+Shift+I").unwrap();
        km.set_override("file.import", Some(new_chord.clone()));
        assert!(km.is_overridden("file.import"));
        assert_eq!(km.effective_chord("file.import"), Some(new_chord.clone()));
        assert_eq!(
            km.overrides().get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );

        // Conflict detection: binding panel.spectrum.focus to Ctrl+Shift+I conflicts with file.import
        assert_eq!(
            km.conflicts_for("panel.spectrum.focus", &new_chord),
            vec!["file.import"]
        );
        assert!(km.conflicts_for("file.import", &new_chord).is_empty());

        // Setting back to default removes override entry
        km.set_override("file.import", KeyChord::parse("Ctrl+O"));
        assert!(!km.is_overridden("file.import"));
        assert!(km.overrides().is_empty());

        // Explicitly unbinding a command with a default stores ""
        km.set_override("help.documentation.open", None);
        assert!(km.is_overridden("help.documentation.open"));
        assert_eq!(km.effective_chord("help.documentation.open"), None);
        assert_eq!(
            km.overrides()
                .get("help.documentation.open")
                .map(String::as_str),
            Some("")
        );

        // Unbinding a command that had no default is a no-op
        km.set_override("panel.spectrum.focus", None);
        assert!(!km.is_overridden("panel.spectrum.focus"));

        // Round-trip through Keymap::from_overrides
        let restored = Keymap::from_overrides(km.overrides());
        assert_eq!(restored, km);

        // Reset single command and reset all
        km.set_override("panel.spectrum.focus", KeyChord::parse("Alt+1"));
        km.reset_command("help.documentation.open");
        assert!(!km.is_overridden("help.documentation.open"));
        assert_eq!(
            km.effective_chord("help.documentation.open"),
            KeyChord::parse("F1")
        );
        assert!(km.is_overridden("panel.spectrum.focus"));

        km.reset_all();
        assert!(km.overrides().is_empty());
        assert_eq!(km.effective_chord("panel.spectrum.focus"), None);
    }
}
