//! Persisted, remappable keyboard shortcut engine backed by [`CommandRegistry`] and
//! [`craft_keymap`].
//!
//! User overrides are stored as a sparse `BTreeMap<String, String>` in `config.toml`:
//! an absent key inherits the [`CommandRegistry`] default, `""` explicitly unbinds a
//! command, and any non-empty canonical chord string overrides it. Redundant overrides
//! matching the default are pruned on write, and OS-reserved shortcuts are rejected via
//! [`craft_keymap::reserved::system`].

use std::collections::BTreeMap;
use std::fmt;

pub use craft_keymap;
use craft_keymap::{
    AssignError, Assigned, Binding, Chord, CommandDef, CommandRef, Key, Keymap as CraftKeymap,
    Mods, Overrides, Platform, Policy, Scope, Scopes, Trigger, reserved,
};

use crate::command_registry::CommandRegistry;

/// Canonical keyboard shortcut chord (`Ctrl`/`Cmd`, `Alt`, `Shift` + [`Key`]) backed by
/// [`craft_keymap::Chord`].
///
/// # Examples
///
/// ```
/// use luracs_core::KeyChord;
///
/// let chord = KeyChord::parse("shift+ctrl+o").unwrap();
/// assert_eq!(chord.format_canonical(), "Ctrl+Shift+O");
/// assert_eq!(chord.format_display(true), "⇧⌘O");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord {
    chord: Chord,
}

/// Active keymap combining [`CommandRegistry`] defaults with sparse user overrides, backed by
/// [`craft_keymap::Keymap`].
///
/// # Examples
///
/// ```
/// use luracs_core::{KeyChord, Keymap};
///
/// let mut km = Keymap::new();
/// let custom = KeyChord::parse("Ctrl+Shift+O").unwrap();
/// km.set_override("file.import", Some(custom));
/// assert_eq!(km.effective_chord("file.import"), Some(custom));
/// assert_eq!(km.conflicts_for("file.exit", &custom), vec!["file.import"]);
/// ```
#[derive(Debug, Clone)]
pub struct Keymap {
    inner: CraftKeymap,
    persisted_overrides: BTreeMap<String, String>,
}

impl KeyChord {
    /// Returns `true` if the `Alt` (`Option` on macOS) modifier is held.
    #[must_use]
    pub const fn alt(self) -> bool {
        self.chord.mods.alt
    }

    /// Returns the underlying [`craft_keymap::Chord`] with `mods.cmd` as the primary command
    /// modifier (`Ctrl` on Linux/Windows, `⌘` on macOS).
    #[must_use]
    pub const fn as_craft(self) -> Chord {
        self.chord
    }

    /// Returns `true` if the primary command modifier (`Ctrl` on Linux/Windows, `⌘` on macOS)
    /// is held.
    #[must_use]
    pub const fn ctrl(self) -> bool {
        self.chord.has_command()
    }

    /// Formats the chord for UI display on `platform` via [`craft_keymap::Chord::display`].
    #[must_use]
    pub fn display_for_platform(&self, platform: Platform) -> String {
        self.chord.display(platform)
    }

    /// Formats the chord in canonical persistence form (`Ctrl+Alt+Shift+<Key>`).
    #[must_use]
    pub fn format_canonical(&self) -> String {
        self.chord.display(Platform::Linux)
    }

    /// Formats the chord for UI display (`⌃⌥⇧⌘` on macOS, `Ctrl+`/`Alt+`/`Shift+` elsewhere).
    #[must_use]
    pub fn format_display(&self, macos: bool) -> String {
        let platform = if macos {
            Platform::Mac
        } else {
            Platform::Linux
        };
        self.display_for_platform(platform)
    }

    /// Wraps a [`craft_keymap::Chord`], folding `ctrl` into `cmd` and rejecting `Escape` or
    /// duplicate `Cmd+Ctrl` modifiers.
    #[must_use]
    pub const fn from_craft(chord: Chord) -> Option<Self> {
        if matches!(chord.key, Key::Escape) || (chord.mods.cmd && chord.mods.ctrl) {
            return None;
        }
        Some(Self {
            chord: chord.effective(Platform::Linux),
        })
    }

    /// Returns `true` if the chord's key is a function key (`F1`–`F35`).
    #[must_use]
    pub const fn is_function_key(self) -> bool {
        self.chord.is_function_key()
    }

    /// Returns the underlying [`craft_keymap::Key`].
    #[must_use]
    pub const fn key(self) -> Key {
        self.chord.key
    }

    /// Constructs a canonical [`KeyChord`] from modifiers and a key name.
    ///
    /// Returns `None` if `key` is not a supported key name or is `Escape`.
    #[must_use]
    pub fn new(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<Self> {
        let parsed = parse_key_token(key.trim())?;
        Some(Self {
            chord: Chord::new(
                Mods {
                    cmd: ctrl,
                    ctrl: false,
                    alt,
                    shift,
                },
                parsed,
            ),
        })
    }

    /// Parses a chord string such as `"Ctrl+O"`, `"Ctrl+Shift+P"`, `"F1"`,
    /// `"Ctrl+,"`, `"Alt+1"`, `"Cmd+K"`, or `"⇧⌘O"` case-insensitively.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let chord = Chord::parse(input).ok()?;
        Self::from_craft(chord)
    }

    /// Returns the portable [`craft_keymap::Chord`] text form (`Cmd+Alt+Shift+Key`).
    #[must_use]
    pub fn portable(&self) -> String {
        self.chord.portable()
    }

    /// Returns `true` if the `Shift` modifier is held.
    #[must_use]
    pub const fn shift(self) -> bool {
        self.chord.mods.shift
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_canonical())
    }
}

impl From<KeyChord> for Chord {
    fn from(chord: KeyChord) -> Self {
        chord.chord
    }
}

impl Keymap {
    /// Returns a reference to the underlying [`craft_keymap::Keymap`].
    #[must_use]
    pub const fn as_craft(&self) -> &CraftKeymap {
        &self.inner
    }

    /// Assigns `chord` as the sole binding of `command_id` using `policy` (`Steal`, `Keep`, or
    /// `Refuse`).
    ///
    /// # Errors
    ///
    /// Returns [`craft_keymap::AssignError`] if `command_id` is unknown, `chord` is reserved by
    /// the operating system, or `policy` is [`Policy::Refuse`] and another command holds `chord`.
    pub fn assign_with_policy(
        &mut self,
        command_id: &str,
        chord: KeyChord,
        policy: Policy,
    ) -> Result<Assigned, AssignError> {
        let cmd = command_ref(command_id);
        let binding = Binding::new(Trigger::single(chord.as_craft()));
        let assigned = self.inner.set_bindings(&cmd, vec![binding], policy)?;
        self.sync_persisted_overrides();
        Ok(assigned)
    }

    /// Returns all *other* command IDs currently bound to `chord`.
    #[must_use]
    pub fn conflicts_for(&self, command_id: &str, chord: &KeyChord) -> Vec<&'static str> {
        let cmd = command_ref(command_id);
        let binding = Binding::new(Trigger::single(chord.as_craft()));
        craft_keymap::editor::holders(&self.inner, &cmd, &binding)
            .into_iter()
            .filter_map(|holder| CommandRegistry::find(&holder.command.id).map(|spec| spec.id))
            .collect()
    }

    /// Returns the underlying [`craft_keymap::Overrides`].
    #[must_use]
    pub fn craft_overrides(&self) -> &Overrides {
        self.inner.overrides()
    }

    /// Returns the built-in default [`KeyChord`] for `command_id`, if any.
    #[must_use]
    pub fn default_chord(&self, command_id: &str) -> Option<KeyChord> {
        self.inner
            .default_bindings(&command_ref(command_id))
            .into_iter()
            .next()
            .and_then(|binding| binding.trigger.chord().and_then(KeyChord::from_craft))
    }

    /// Returns the effective [`KeyChord`] for `command_id` after applying overrides.
    #[must_use]
    pub fn effective_chord(&self, command_id: &str) -> Option<KeyChord> {
        self.inner
            .bindings(&command_ref(command_id))
            .into_iter()
            .next()
            .and_then(|binding| binding.trigger.chord().and_then(KeyChord::from_craft))
    }

    /// Returns the formatted display label for `command_id`'s effective shortcut.
    #[must_use]
    pub fn effective_label(&self, command_id: &str, macos: bool) -> Option<String> {
        self.effective_chord(command_id)
            .map(|chord| chord.format_display(macos))
    }

    /// Builds a keymap for the current platform from [`CommandRegistry`] defaults plus
    /// [`craft_keymap::Overrides`].
    #[must_use]
    pub fn from_craft_overrides(overrides: Overrides) -> Self {
        Self::from_craft_overrides_for_platform(overrides, Platform::current())
    }

    /// Builds a keymap for `platform` from [`CommandRegistry`] defaults plus
    /// [`craft_keymap::Overrides`].
    #[must_use]
    pub fn from_craft_overrides_for_platform(overrides: Overrides, platform: Platform) -> Self {
        let mut map = Self::new_for_platform(platform);
        map.inner.set_overrides(overrides);
        map.sync_persisted_overrides();
        map
    }

    /// Builds a keymap from [`CommandRegistry`] defaults plus persisted `overrides`.
    ///
    /// Unknown command IDs, invalid or OS-reserved chords, and redundant overrides matching the
    /// default are normalized away.
    #[must_use]
    pub fn from_overrides(overrides: &BTreeMap<String, String>) -> Self {
        let mut map = Self::new();
        // NOTE: Silently drop unknown IDs and unparseable/reserved chords so stale `config.toml`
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
        self.persisted_overrides.contains_key(command_id)
    }

    /// Returns `true` if `chord` is reserved by the operating system on this keymap's platform.
    #[must_use]
    pub fn is_reserved(&self, chord: &KeyChord) -> bool {
        self.inner.is_reserved(&chord.as_craft())
    }

    /// Builds a keymap for the current platform with [`CommandRegistry`] defaults and OS-reserved
    /// chord protection.
    #[must_use]
    pub fn new() -> Self {
        Self::new_for_platform(Platform::current())
    }

    /// Builds a keymap for `platform` with [`CommandRegistry`] defaults and OS-reserved chord
    /// protection.
    #[must_use]
    pub fn new_for_platform(platform: Platform) -> Self {
        let inner = CraftKeymap::new(build_catalog(), Scopes::new(), platform)
            .with_reserved(reserved::system(platform));
        Self {
            inner,
            persisted_overrides: BTreeMap::new(),
        }
    }

    /// Returns the sparse persisted overrides map (`command_id -> canonical chord | ""`).
    #[must_use]
    pub const fn overrides(&self) -> &BTreeMap<String, String> {
        &self.persisted_overrides
    }

    /// Returns the [`craft_keymap::Platform`] this keymap was constructed for.
    #[must_use]
    pub fn platform(&self) -> Platform {
        self.inner.platform()
    }

    /// Resets all commands back to their built-in defaults.
    pub fn reset_all(&mut self) {
        self.inner.reset_all();
        self.persisted_overrides.clear();
    }

    /// Resets `command_id` back to its built-in default shortcut.
    pub fn reset_command(&mut self, command_id: &str) {
        let _ = self.inner.reset(&command_ref(command_id));
        self.sync_persisted_overrides();
    }

    /// Overrides `command_id` to `chord` (`None` explicitly unbinds).
    ///
    /// If `chord` matches the command's built-in default, any override entry is removed.
    /// Unknown commands and OS-reserved chords are ignored.
    pub fn set_override(&mut self, command_id: &str, chord: Option<KeyChord>) {
        // INVARIANT: `overrides` stays sparse — entries equal to the built-in default are
        // removed, and `""` encodes an explicit unbind of a command that has a default.
        let cmd = command_ref(command_id);
        match chord {
            Some(parsed) => {
                let binding = Binding::new(Trigger::single(parsed.as_craft()));
                drop(self.inner.set_bindings(&cmd, vec![binding], Policy::Keep));
            }
            None => {
                let _ = self.inner.clear(&cmd);
            }
        }
        self.sync_persisted_overrides();
    }

    fn sync_persisted_overrides(&mut self) {
        self.persisted_overrides.clear();
        for (key, texts) in self.inner.overrides().iter() {
            if CommandRegistry::find(key).is_none() {
                continue;
            }
            if texts.is_empty() {
                self.persisted_overrides
                    .insert(key.to_owned(), String::new());
            } else if let Some(chord) = self.effective_chord(key) {
                self.persisted_overrides
                    .insert(key.to_owned(), chord.format_canonical());
            }
        }
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self::new()
    }
}

impl Eq for Keymap {}

impl PartialEq for Keymap {
    fn eq(&self, other: &Self) -> bool {
        self.inner.platform() == other.inner.platform()
            && self.persisted_overrides == other.persisted_overrides
    }
}

fn build_catalog() -> Vec<CommandDef> {
    CommandRegistry::all()
        .iter()
        .map(|spec| {
            let mut def = CommandDef::new(spec.id, spec.label, Scope::app()).with_path(vec![
                spec.category.label().to_owned(),
                spec.label.to_owned(),
            ]);
            if let Some(shortcut) = spec.shortcut
                && let Some(chord) = KeyChord::parse(shortcut)
            {
                def = def.with_default(Binding::new(Trigger::single(chord.as_craft())));
            }
            def
        })
        .collect()
}

/// Canonicalizes a single key token into a stable [`craft_keymap::Key`] name.
///
/// Returns `None` for empty, unrecognized, or reserved keys (such as `Escape`).
#[must_use]
pub fn canonicalize_key(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = parse_key_token(trimmed)?;
    Some(key.name())
}

/// Converts a `LuRaCs` command ID into a [`craft_keymap::CommandRef`].
#[must_use]
pub fn command_ref(command_id: &str) -> CommandRef {
    CommandRef::new(command_id)
}

fn parse_key_token(raw: &str) -> Option<Key> {
    let key = match raw.to_ascii_lowercase().as_str() {
        "leftbracket" => Key::OpenBracket,
        "rightbracket" => Key::CloseBracket,
        _ => Key::parse(raw)?,
    };
    // INVARIANT: `Escape` is intentionally omitted so modals and the command palette
    // can always rely on it as an unbindable cancel key.
    (key != Key::Escape).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_chord_parse_format_and_roundtrip() {
        let cases = [
            ("Ctrl+O", "Ctrl+O", "⌘O"),
            ("ctrl+shift+p", "Ctrl+Shift+P", "⇧⌘P"),
            ("Shift+Ctrl+Alt+k", "Ctrl+Alt+Shift+K", "⌥⇧⌘K"),
            ("F1", "F1", "F1"),
            ("Ctrl+,", "Ctrl+,", "⌘,"),
            ("Alt+1", "Alt+1", "⌥1"),
            ("Cmd+Delete", "Ctrl+Delete", "⌘⌦"),
            ("Ctrl++", "Ctrl++", "⌘+"),
            ("+", "+", "+"),
            ("Ctrl+Plus", "Ctrl++", "⌘+"),
            ("Ctrl+Minus", "Ctrl+-", "⌘-"),
            ("Ctrl+Tab", "Ctrl+Tab", "⌘⇥"),
        ];

        assert_eq!(canonicalize_key("leftbracket"), Some("["));
        assert_eq!(canonicalize_key("rightbracket"), Some("]"));
        assert_eq!(canonicalize_key("Escape"), None);
        assert_eq!(canonicalize_key("   "), None);

        for (raw, canonical, macos) in cases {
            let chord = KeyChord::parse(raw).unwrap();
            assert_eq!(chord.format_canonical(), canonical);
            assert_eq!(chord.format_display(false), canonical);
            assert_eq!(chord.format_display(true), macos);
            assert_eq!(KeyChord::parse(&chord.format_canonical()), Some(chord));
            assert_eq!(KeyChord::parse(&chord.portable()), Some(chord));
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
    fn keymap_defaults_overrides_and_conflicts() {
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
        assert_eq!(km.overrides().len(), 0);

        // Remap file.import to Ctrl+Shift+I
        let new_chord = KeyChord::parse("Ctrl+Shift+I").unwrap();
        km.set_override("file.import", Some(new_chord));
        assert!(km.is_overridden("file.import"));
        assert_eq!(km.effective_chord("file.import"), Some(new_chord));
        assert_eq!(
            km.overrides().get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );

        // Conflict detection: binding panel.spectrum.focus to Ctrl+Shift+I conflicts with file.import
        assert_eq!(
            km.conflicts_for("panel.spectrum.focus", &new_chord),
            vec!["file.import"]
        );
        assert_eq!(
            km.conflicts_for("file.import", &new_chord),
            Vec::<&str>::new()
        );

        // Setting back to default removes override entry
        km.set_override("file.import", KeyChord::parse("Ctrl+O"));
        assert!(!km.is_overridden("file.import"));
        assert_eq!(km.overrides().len(), 0);
    }

    #[test]
    fn keymap_unbind_roundtrip_and_reset() {
        let mut km = Keymap::new();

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

        // Round-trip through Keymap::from_overrides and Keymap::from_craft_overrides
        let restored = Keymap::from_overrides(km.overrides());
        assert_eq!(restored, km);
        let craft_restored = Keymap::from_craft_overrides(km.craft_overrides().clone());
        assert_eq!(craft_restored, km);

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
        assert_eq!(km.overrides().len(), 0);
        assert_eq!(km.effective_chord("panel.spectrum.focus"), None);
    }

    #[test]
    fn keymap_reserved_os_chords_and_assign_policies() {
        let mut mac = Keymap::new_for_platform(Platform::Mac);
        let cmd_tab = KeyChord::parse("Cmd+Tab").unwrap();
        assert!(mac.is_reserved(&cmd_tab));
        assert!(matches!(
            mac.assign_with_policy("file.import", cmd_tab, Policy::Steal),
            Err(AssignError::Reserved(_))
        ));
        // set_override ignores OS-reserved chords without mutating existing binding.
        mac.set_override("file.import", Some(cmd_tab));
        assert_eq!(
            mac.effective_chord("file.import"),
            KeyChord::parse("Ctrl+O")
        );

        let mut linux = Keymap::new_for_platform(Platform::Linux);
        let alt_f4 = KeyChord::parse("Alt+F4").unwrap();
        assert!(linux.is_reserved(&alt_f4));
        assert!(matches!(
            linux.assign_with_policy("file.import", alt_f4, Policy::Keep),
            Err(AssignError::Reserved(_))
        ));

        // Policy::Refuse rejects clashing chord; Policy::Steal takes it from the holder.
        let ctrl_o = KeyChord::parse("Ctrl+O").unwrap();
        assert!(matches!(
            linux.assign_with_policy("panel.console.focus", ctrl_o, Policy::Refuse),
            Err(AssignError::Taken(_))
        ));
        let assigned = linux
            .assign_with_policy("panel.console.focus", ctrl_o, Policy::Steal)
            .unwrap();
        assert_eq!(assigned.taken_from.len(), 1);
        assert_eq!(
            assigned.taken_from.first().map(|binding| &binding.command),
            Some(&command_ref("file.import"))
        );
        assert_eq!(linux.effective_chord("file.import"), None);
        assert_eq!(linux.effective_chord("panel.console.focus"), Some(ctrl_o));
    }
}
