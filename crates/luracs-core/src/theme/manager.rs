//! Built-in `LuRaCs` presets, Craft theme store integration, and [`ThemeManager`].
//!
//! [`craft_theme::ThemeDef`], [`craft_theme::Resolved`], and [`craft_theme_store::Store`] form the
//! single source of truth for built-in and user themes. [`ThemeManager`] registers `LuRaCs`'s
//! compiled-in Catppuccin Mocha and Catppuccin Latte presets alongside [`craft_theme::builtins`],
//! loads user library themes and persists selections via [`craft_theme_store::Store`] opened at
//! `<config>/themes` ([`craft_theme_store::SuiteDir::at`]) or in memory for tests
//! ([`craft_theme_store::SuiteDir::memory`]), and tracks a monotonic [`ThemeManager::version`]
//! counter so retained plot widgets know when to rebuild cached styles.

/// Canonical identifiers for compiled-in themes.
pub mod names {
    /// Catppuccin Latte light theme identifier.
    pub const CATPPUCCIN_LATTE: &str = "catppuccin-latte";
    /// Catppuccin Mocha dark theme identifier.
    pub const CATPPUCCIN_MOCHA: &str = "catppuccin-mocha";
    /// Classic Dark theme identifier (ported from the legacy Python Qt dark palette).
    pub const CLASSIC_DARK: &str = "classic-dark";
    /// Classic Light theme identifier (ported from the legacy Python Qt light theme).
    pub const CLASSIC_LIGHT: &str = "classic-light";
    /// Craft default suite theme identifier (`"craft.artcraft"`).
    pub const CRAFT_ARTCRAFT: &str = craft_theme::SUITE_DEFAULT;
    /// Default theme identifier used when no user preference is configured.
    pub const DEFAULT: &str = CATPPUCCIN_MOCHA;
}

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use craft_theme::{
    Appearance, Contrast, Mode, Resolved, Rgba, Size, TextSize, ThemeDef, Variants,
};
use craft_theme_store::{Scope, SelectionChange, Store, StoreOptions, SuiteDir};
use luracs_domain::Color;
use thiserror::Error;

/// Compiled-in `LuRaCs` `craft-design-theme` v1 JSON presets, parsed once via
/// `craft_theme::format::parse`. Add new bundled themes here and place
/// their JSON files in `resources/themes/`.
const LURACS_BUILTIN_SOURCES: [(&str, &str); 4] = [
    (
        names::CATPPUCCIN_MOCHA,
        include_str!("../../../../resources/themes/catppuccin-mocha.json"),
    ),
    (
        names::CATPPUCCIN_LATTE,
        include_str!("../../../../resources/themes/catppuccin-latte.json"),
    ),
    (
        names::CLASSIC_DARK,
        include_str!("../../../../resources/themes/classic-dark.json"),
    ),
    (
        names::CLASSIC_LIGHT,
        include_str!("../../../../resources/themes/classic-light.json"),
    ),
];

static LURACS_BUILTINS: LazyLock<Vec<ThemeDef>> = LazyLock::new(|| {
    LURACS_BUILTIN_SOURCES
        .iter()
        .filter_map(|(id, src)| match craft_theme::format::parse(src.as_bytes()) {
            Ok(file) => Some(file.theme),
            Err(errors) => {
                tracing::error!(theme = id, error = ?errors, "invalid bundled craft theme JSON");
                None
            }
        })
        .collect()
});

/// Fully resolved plot colors ready for retained plot widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPlotColors {
    /// Effective plot axis and tick color.
    pub axis: Color,
    /// Effective plot canvas background color.
    pub background: Color,
    /// Effective plot grid line color.
    pub grid: Color,
    /// Effective non-empty series accent color sequence.
    pub series: Vec<Color>,
}

/// Error returned when selecting a theme.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Requested theme ID is not present in [`ThemeRegistry`].
    #[error("unknown theme: {0:?}")]
    UnknownTheme(String),
}

/// Owns the [`craft_theme_store::Store`], [`ThemeRegistry`], active [`craft_theme::ThemeDef`],
/// resolved tokens, change version counter, and event queue.
///
/// # Examples
///
/// ```
/// use luracs_core::theme::{ThemeManager, names};
///
/// let mut mgr = ThemeManager::in_memory(Some(names::CATPPUCCIN_MOCHA));
/// assert_eq!(mgr.current_name(), names::CATPPUCCIN_MOCHA);
/// assert_eq!(mgr.version(), 0);
///
/// mgr.set_theme_by_name(names::CATPPUCCIN_LATTE).unwrap();
/// assert_eq!(mgr.current_name(), names::CATPPUCCIN_LATTE);
/// assert_eq!(mgr.version(), 1);
/// assert_eq!(mgr.drain_events().len(), 1);
/// ```
pub struct ThemeManager {
    appearance: Appearance,
    current: ThemeDef,
    events: VecDeque<ThemeManagerEvent>,
    registry: ThemeRegistry,
    resolved: Resolved,
    store: Store,
    version: u64,
}

/// Events emitted by [`ThemeManager`] when the active theme or appearance changes.
#[derive(Debug, Clone)]
pub enum ThemeManagerEvent {
    /// Emitted on every successful [`ThemeManager::set_theme_by_name`],
    /// [`ThemeManager::refresh_current`], or [`ThemeManager::set_appearance`] so callers can
    /// persist the selection.
    ThemeChanged {
        /// Canonical machine ID of the newly active theme.
        name: String,
    },
}

/// Ordered registry mapping canonical theme IDs to [`craft_theme::ThemeDef`]s.
#[derive(Debug, Default, Clone)]
pub struct ThemeRegistry {
    order: Vec<String>,
    themes: HashMap<String, ThemeDef>,
}

/// Convenience result alias for theme operations.
pub type ThemeResult<T> = Result<T, ThemeError>;

impl ResolvedPlotColors {
    /// Derives [`ResolvedPlotColors`] directly from a [`craft_theme::Resolved`] token set.
    #[must_use]
    pub fn from_resolved(resolved: &Resolved) -> Self {
        let colors = &resolved.tokens.color;
        Self {
            axis: rgba_to_color(colors.text.muted),
            background: rgba_to_color(colors.surface.canvas),
            grid: rgba_to_color(colors.overlay.grid),
            series: colors
                .data
                .series
                .iter()
                .copied()
                .map(rgba_to_color)
                .collect(),
        }
    }
}

impl ThemeManager {
    /// Returns the currently active [`craft_theme::Appearance`].
    #[must_use]
    pub const fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// Returns the compiled-in Craft themes from [`craft_theme::builtins`].
    #[must_use]
    pub fn craft_builtins() -> &'static [ThemeDef] {
        craft_theme::builtins()
    }

    /// Returns the currently active [`craft_theme::ThemeDef`].
    #[must_use]
    pub const fn current(&self) -> &ThemeDef {
        &self.current
    }

    /// Returns the canonical machine ID of the currently active theme.
    #[must_use]
    pub fn current_name(&self) -> &str {
        self.current.id.as_str()
    }

    /// Drains and returns all pending [`ThemeManagerEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<ThemeManagerEvent> {
        self.events.drain(..).collect()
    }

    fn emit(&mut self, ev: ThemeManagerEvent) {
        self.events.push_back(ev);
    }

    /// Imports a `craft-design-theme` v1 JSON file from `path` into the user's
    /// [`craft_theme_store::Store`] library, reloads the registry, and returns the
    /// imported theme's canonical ID.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if reading, parsing, or storing the theme fails.
    pub fn import_theme_file(&mut self, path: &Path, replace: bool) -> Result<String, String> {
        let bytes = std::fs::read(path)
            .map_err(|err| format!("failed to read theme file {}: {err}", path.display()))?;
        let outcome = self
            .store
            .import(&bytes, replace)
            .map_err(|err| format!("failed to import theme {}: {err}", path.display()))?;
        drop(self.reload());
        Ok(outcome.record.theme.id.as_str().to_owned())
    }

    /// Constructs an in-memory [`ThemeManager`] backed by [`SuiteDir::memory`],
    /// suitable for unit tests and isolated runs without touching the filesystem.
    #[must_use]
    pub fn in_memory(preferred: Option<&str>) -> Self {
        Self::new(PathBuf::new(), preferred)
    }

    /// Constructs a [`ThemeManager`], opening a [`craft_theme_store::Store`] at
    /// [`SuiteDir::at`] for `themes_dir` (or [`SuiteDir::memory`] when `themes_dir` is empty),
    /// registering `LuRaCs` presets, [`craft_theme::builtins`], and user library themes.
    ///
    /// Resolves `preferred` to a registered theme, falling back to [`names::DEFAULT`]
    /// and then to the first available theme. The caller is responsible for applying
    /// [`Self::resolved`] or [`Self::current`] to the UI renderer after construction.
    #[must_use]
    pub fn new<P: Into<PathBuf>>(themes_dir: P, preferred: Option<&str>) -> Self {
        let themes_dir = themes_dir.into();
        let suite_dir = if themes_dir.as_os_str().is_empty() {
            SuiteDir::memory()
        } else {
            SuiteDir::at(&themes_dir)
        };
        let mut store = Store::open(
            &suite_dir,
            StoreOptions::new(concat!("luracs ", env!("CARGO_PKG_VERSION"))),
        );
        if let Err(problem) = store.load_selection() {
            tracing::warn!("craft theme store selection: {problem}");
        }

        let mut registry = ThemeRegistry::with_builtins();
        drop(load_store_library(&mut registry, &mut store));

        let current = preferred
            .and_then(|name| registry.get(name).cloned())
            .or_else(|| registry.get(names::DEFAULT).cloned())
            .or_else(|| registry.iter().next().cloned())
            .unwrap_or_else(catppuccin_mocha);

        let appearance = default_appearance_for(&current);
        let resolved = craft_theme::resolve(&current, appearance, None);

        tracing::debug!(
            active = %current.id,
            total_themes = registry.len(),
            store_dir = ?store.dir(),
            "Initialized theme manager"
        );

        Self {
            appearance,
            current,
            events: VecDeque::new(),
            registry,
            resolved,
            store,
            version: 0,
        }
    }

    /// Refreshes the active theme from the registry (typically after [`Self::reload`]),
    /// re-resolves [`Self::resolved`], bumps [`Self::version`], and emits
    /// [`ThemeManagerEvent::ThemeChanged`].
    ///
    /// # Errors
    ///
    /// Currently infallible (`Ok(())` is always returned); falls back to retaining the
    /// existing active theme if its ID is no longer present in the registry.
    pub fn refresh_current(&mut self) -> ThemeResult<()> {
        let id = self.current.id.as_str();
        let current = self
            .registry
            .get(id)
            .cloned()
            .unwrap_or_else(|| self.current.clone());
        self.resolved = craft_theme::resolve(&current, self.appearance, None);
        self.current = current;
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.id.as_str().to_owned(),
        });
        Ok(())
    }

    /// Returns a reference to the underlying [`ThemeRegistry`].
    #[must_use]
    pub const fn registry(&self) -> &ThemeRegistry {
        &self.registry
    }

    /// Rescans the [`craft_theme_store::Store`] library while keeping built-ins registered,
    /// returning any per-entry library diagnostic messages without aborting.
    pub fn reload(&mut self) -> Vec<String> {
        if let Err(problem) = self.store.load_selection() {
            tracing::warn!("craft theme store selection: {problem}");
        }
        let mut registry = ThemeRegistry::with_builtins();
        let problems = load_store_library(&mut registry, &mut self.store);
        self.registry = registry;
        problems
    }

    /// Resolves the active theme for an explicit [`craft_theme::Appearance`] without
    /// mutating manager state.
    #[must_use]
    pub fn resolve_with(&self, appearance: Appearance) -> Resolved {
        craft_theme::resolve(&self.current, appearance, None)
    }

    /// Returns the cached [`craft_theme::Resolved`] tokens for the active theme and appearance.
    #[must_use]
    pub const fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// Derives [`ResolvedPlotColors`] directly from [`Self::resolved`].
    #[must_use]
    pub fn resolved_plot_colors(&self) -> ResolvedPlotColors {
        ResolvedPlotColors::from_resolved(&self.resolved)
    }

    /// Updates the active [`craft_theme::Appearance`], re-resolves [`Self::resolved`],
    /// bumps [`Self::version`], and emits [`ThemeManagerEvent::ThemeChanged`].
    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.appearance = appearance;
        self.resolved = craft_theme::resolve(&self.current, appearance, None);
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.id.as_str().to_owned(),
        });
    }

    /// Switches the active theme to `name`, persists selection changes to the backing
    /// [`craft_theme_store::Store`] when applicable, bumps [`Self::version`], and emits
    /// [`ThemeManagerEvent::ThemeChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError::UnknownTheme`] if `name` is not registered.
    pub fn set_theme_by_name(&mut self, name: &str) -> ThemeResult<()> {
        let theme = self
            .registry
            .get(name)
            .cloned()
            .ok_or_else(|| ThemeError::UnknownTheme(name.to_owned()))?;
        self.appearance.mode = default_mode_for(&theme);
        self.resolved = craft_theme::resolve(&theme, self.appearance, None);

        // Persist selection into `craft-theme-store` when picking a Craft built-in or library theme.
        if theme.id.is_builtin() || self.store.theme(&theme.id).is_some() {
            let base = self.store.accepted().clone();
            if let Err(err) =
                self.store
                    .update(&base, Scope::Suite, SelectionChange::pick_theme(&theme))
            {
                tracing::debug!(theme = %theme.id, "craft theme store update skipped: {err}");
            }
        }

        self.current = theme;
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.id.as_str().to_owned(),
        });
        Ok(())
    }

    /// Returns a reference to the backing [`craft_theme_store::Store`].
    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// Returns a mutable reference to the backing [`craft_theme_store::Store`].
    pub const fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    /// Returns the monotonic counter bumped on every [`Self::set_theme_by_name`],
    /// [`Self::refresh_current`], or [`Self::set_appearance`], used by retained widgets
    /// to detect style invalidation.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }
}

impl ThemeRegistry {
    /// Returns `true` if a theme with `name` is registered.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.themes.contains_key(name)
    }

    /// Returns a reference to the registered [`craft_theme::ThemeDef`] for `name`, if any.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ThemeDef> {
        self.themes.get(name)
    }

    /// Returns `true` if no themes are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.themes.is_empty()
    }

    /// Iterates over registered themes in display order.
    pub fn iter(&self) -> impl Iterator<Item = &ThemeDef> {
        self.order.iter().filter_map(|name| self.themes.get(name))
    }

    /// Returns the number of registered themes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.themes.len()
    }

    /// Iterates over registered theme IDs in display order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    /// Inserts or replaces a theme by [`ThemeDef::id`], preserving its display position on
    /// replacement.
    pub fn register(&mut self, theme: ThemeDef) {
        let id = theme.id.as_str().to_owned();
        if !self.themes.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.themes.insert(id, theme);
    }

    /// Constructs a [`ThemeRegistry`] pre-populated with `LuRaCs`'s presets and all
    /// [`craft_theme::builtins`] themes.
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut registry = Self::default();
        for def in luracs_builtins() {
            registry.register(def);
        }
        for def in craft_theme::builtins() {
            registry.register(def.clone());
        }
        registry
    }
}

impl fmt::Debug for ThemeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThemeManager")
            .field("current", &self.current.id.as_str())
            .field("appearance", &self.appearance)
            .field("version", &self.version)
            .field("store_dir", &self.store.dir())
            .field("total_themes", &self.registry.len())
            .finish_non_exhaustive()
    }
}

#[expect(
    clippy::expect_used,
    reason = "bundled theme registry is statically non-empty"
)]
fn lookup_luracs_builtin(id: &str) -> ThemeDef {
    // INVARIANT: `LURACS_BUILTINS` and `craft_theme::builtins()` are statically embedded
    // and validated by `every_luracs_builtin_json_passes_full_craft_validation`.
    LURACS_BUILTINS
        .iter()
        .find(|def| def.id.as_str() == id)
        .or_else(|| craft_theme::builtins().first())
        .cloned()
        .expect("bundled theme registry is non-empty")
}

/// Returns the built-in Catppuccin Latte light [`craft_theme::ThemeDef`].
#[must_use]
pub fn catppuccin_latte() -> ThemeDef {
    lookup_luracs_builtin(names::CATPPUCCIN_LATTE)
}

/// Returns the built-in Catppuccin Mocha dark [`craft_theme::ThemeDef`].
#[must_use]
pub fn catppuccin_mocha() -> ThemeDef {
    lookup_luracs_builtin(names::CATPPUCCIN_MOCHA)
}

/// Returns the built-in Classic Dark [`craft_theme::ThemeDef`] built from the official
/// Qt 6 Fusion Dark palette (`#323232` surfaces, `#242424` base canvas, `#308cc6` accent).
#[must_use]
pub fn classic_dark() -> ThemeDef {
    lookup_luracs_builtin(names::CLASSIC_DARK)
}

/// Returns the built-in Classic Light [`craft_theme::ThemeDef`] built from the official
/// Qt 6 Fusion Light palette (`#efefef` window surfaces, `#ffffff` canvas, `#308cc6` accent).
#[must_use]
pub fn classic_light() -> ThemeDef {
    lookup_luracs_builtin(names::CLASSIC_LIGHT)
}

/// Converts a [`Color`] into a [`craft_theme::Rgba`].
#[must_use]
pub const fn color_to_rgba(color: Color) -> Rgba {
    Rgba([color.red, color.green, color.blue, color.alpha])
}

/// Returns the default [`craft_theme::Appearance`] for a [`craft_theme::ThemeDef`].
#[must_use]
pub const fn default_appearance_for(def: &ThemeDef) -> Appearance {
    Appearance {
        mode: default_mode_for(def),
        contrast: Contrast::Standard,
        size: Size::Comfortable,
        text_size: TextSize::Small,
        reduced_motion: false,
    }
}

/// Returns the default [`craft_theme::Mode`] for a [`craft_theme::ThemeDef`] based on its
/// declared [`craft_theme::Variants`].
#[must_use]
pub const fn default_mode_for(def: &ThemeDef) -> Mode {
    match def.variants {
        Variants::LightOnly => Mode::Light,
        Variants::Both | Variants::DarkOnly => Mode::Dark,
    }
}

fn load_store_library(registry: &mut ThemeRegistry, store: &mut Store) -> Vec<String> {
    let library = store.library();
    let mut problems = Vec::with_capacity(library.problems.len());
    for problem in &library.problems {
        tracing::warn!("craft theme library: {problem}");
        problems.push(problem.to_string());
    }
    for entry in library.entries {
        registry.register(entry.theme);
    }
    problems
}

/// Returns `LuRaCs`'s compiled-in [`craft_theme::ThemeDef`] presets.
#[must_use]
pub fn luracs_builtins() -> Vec<ThemeDef> {
    LURACS_BUILTINS.clone()
}

/// Converts a [`craft_theme::Rgba`] into a [`Color`].
#[must_use]
pub const fn rgba_to_color(rgba: Rgba) -> Color {
    Color::from_rgba_unmultiplied(rgba.0[0], rgba.0[1], rgba.0[2], rgba.0[3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_theme::ThemeId;

    #[test]
    fn every_luracs_builtin_json_passes_full_craft_validation() {
        for (id, src) in LURACS_BUILTIN_SOURCES {
            let parsed = craft_theme::format::parse(src.as_bytes());
            assert!(
                parsed.is_ok(),
                "bundled theme {id} failed craft validation: {:?}",
                parsed.err()
            );
            let file = parsed.unwrap();
            assert!(
                file.unknown_keys.is_empty(),
                "bundled theme {id} contains unknown keys: {:?}",
                file.unknown_keys
            );
            assert_eq!(file.theme.id.as_str(), id);
        }
    }

    #[test]
    fn bundled_themes_preserve_canonical_status_colors() {
        let cases: [(&str, ThemeDef, [&str; 8]); 4] = [
            (
                names::CATPPUCCIN_MOCHA,
                catppuccin_mocha(),
                [
                    "#a6e3a1",
                    "#a6e3a126",
                    "#a6e3a178",
                    "#a6e3a1",
                    "#f38ba8",
                    "#f38ba826",
                    "#f38ba878",
                    "#f38ba8",
                ],
            ),
            (
                names::CATPPUCCIN_LATTE,
                catppuccin_latte(),
                [
                    "#40a02b",
                    "#40a02b26",
                    "#40a02b78",
                    "#40a02b",
                    "#d20f39",
                    "#d20f3926",
                    "#d20f3978",
                    "#d20f39",
                ],
            ),
            (
                names::CLASSIC_DARK,
                classic_dark(),
                [
                    "#27ae60",
                    "#27ae6026",
                    "#27ae6078",
                    "#27ae60",
                    "#da4453",
                    "#da445326",
                    "#da445378",
                    "#da4453",
                ],
            ),
            (
                names::CLASSIC_LIGHT,
                classic_light(),
                [
                    "#27ae60",
                    "#27ae6026",
                    "#27ae6078",
                    "#27ae60",
                    "#da4453",
                    "#da445326",
                    "#da445378",
                    "#da4453",
                ],
            ),
        ];

        for (id, def, expected) in cases {
            let resolved = craft_theme::resolve(&def, default_appearance_for(&def), None);
            let status = &resolved.tokens.color.status;
            let actual = [
                status.good.text.to_hex(),
                status.good.soft.to_hex(),
                status.good.border.to_hex(),
                status.good.solid.to_hex(),
                status.bad.text.to_hex(),
                status.bad.soft.to_hex(),
                status.bad.border.to_hex(),
                status.bad.solid.to_hex(),
            ];
            let expected_owned: [String; 8] = expected.map(str::to_owned);
            assert_eq!(
                actual, expected_owned,
                "status good/bad tokens drifted from canonical palette in {id}"
            );
        }
    }

    #[test]
    fn import_theme_file_registers_and_activates_user_theme() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_import_theme_file_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let src_path = dir.join("my-custom.json");
        let custom_json = r##"{
            "schema": "craft-design-theme",
            "schema_version": 1,
            "id": "my-custom",
            "name": "My Custom",
            "version": 1,
            "variants": "dark",
            "contrast_intent": "standard",
            "seeds": {
                "accent": "#64a0dc",
                "neutral": "#20222a",
                "status": {
                    "bad": "#ef5350",
                    "good": "#4caf50",
                    "info": "#64a0dc",
                    "warn": "#f59e0b"
                }
            },
            "shape": null
        }"##;
        std::fs::write(&src_path, custom_json).unwrap();

        let mut mgr = ThemeManager::new(&dir, Some(names::CATPPUCCIN_MOCHA));
        let imported_id = mgr.import_theme_file(&src_path, false).unwrap();
        assert_eq!(imported_id, "my-custom");
        assert!(mgr.registry().contains("my-custom"));
        mgr.set_theme_by_name("my-custom").unwrap();
        assert_eq!(mgr.current_name(), "my-custom");

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn builtins_and_registry_contain_expected_themes() {
        let mocha = catppuccin_mocha();
        let latte = catppuccin_latte();
        assert_eq!(mocha.id.as_str(), names::CATPPUCCIN_MOCHA);
        assert_eq!(latte.id.as_str(), names::CATPPUCCIN_LATTE);
        assert_eq!(default_mode_for(&mocha), Mode::Dark);
        assert_eq!(default_mode_for(&latte), Mode::Light);

        let sample = Color::from_rgba_unmultiplied(10, 20, 30, 40);
        assert_eq!(rgba_to_color(color_to_rgba(sample)), sample);

        let expected_builtin_count = luracs_builtins().len() + craft_theme::builtins().len();
        let reg = ThemeRegistry::with_builtins();
        assert!(!reg.is_empty());
        assert_eq!(reg.len(), expected_builtin_count);
        assert!(reg.contains(names::CATPPUCCIN_MOCHA));
        assert!(reg.contains(names::CATPPUCCIN_LATTE));
        assert!(reg.contains(names::CRAFT_ARTCRAFT));
        assert!(reg.contains("craft.graphite"));
        assert_eq!(reg.iter().count(), expected_builtin_count);
        assert_eq!(reg.names().count(), expected_builtin_count);
    }

    fn seed_user_custom_theme(dir: &Path) {
        let mut custom = catppuccin_mocha();
        custom.id = ThemeId::parse("user-custom").unwrap();
        custom.name = "User Custom".into();
        let mut seed_store = Store::open(&SuiteDir::at(dir), StoreOptions::new("luracs-test"));
        let custom_file = craft_theme::format::to_file(&custom).unwrap();
        let custom_json = craft_theme::format::write(&custom_file).unwrap();
        seed_store.import(custom_json.as_bytes(), false).unwrap();
    }

    #[test]
    fn store_persistence_loads_custom_theme() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_craft_theme_store_custom_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        seed_user_custom_theme(&dir);

        let mut mgr = ThemeManager::new(&dir, Some("user-custom"));
        assert_eq!(mgr.current_name(), "user-custom");
        assert_eq!(mgr.version(), 0);
        assert_eq!(mgr.store().dir(), Some(dir.clone()));
        assert!(mgr.registry().contains("user-custom"));
        assert_ne!(mgr.resolved_plot_colors().series.len(), 0);

        mgr.refresh_current().unwrap();
        assert_eq!(mgr.version(), 1);
        assert_eq!(mgr.reload(), Vec::<String>::new());
        assert!(mgr.registry().contains("user-custom"));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn manager_switches_themes_and_persists_builtin() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_craft_theme_store_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut mgr = ThemeManager::new(&dir, Some(names::CATPPUCCIN_MOCHA));
        mgr.set_theme_by_name(names::CATPPUCCIN_LATTE).unwrap();
        assert!(matches!(
            mgr.set_theme_by_name("no-such-theme"),
            Err(ThemeError::UnknownTheme(_))
        ));
        assert_eq!(mgr.current_name(), names::CATPPUCCIN_LATTE);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        assert_eq!(mgr.version(), 1);

        // Switching to a Craft built-in persists into `store` and resolves cleanly.
        mgr.set_theme_by_name("craft.graphite").unwrap();
        assert_eq!(mgr.current_name(), "craft.graphite");
        assert_eq!(mgr.version(), 2);
        assert_eq!(
            mgr.store()
                .accepted()
                .suite
                .theme_dark
                .as_ref()
                .map(ThemeId::as_str),
            Some("craft.graphite")
        );
        assert_eq!(mgr.drain_events().len(), 2);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn in_memory_theme_manager_uses_memory_store_and_resolves_craft_themes() {
        let mut mgr = ThemeManager::in_memory(Some("craft.graphite"));
        assert!(mgr.store().dir().is_none());
        assert_eq!(mgr.current_name(), "craft.graphite");
        assert_eq!(mgr.resolved().variant_used, Mode::Dark);

        let plot = mgr.resolved_plot_colors();
        assert_eq!(plot.series.len(), 8);

        let light_appearance = Appearance {
            mode: Mode::Light,
            contrast: Contrast::Standard,
            size: Size::Compact,
            text_size: TextSize::Small,
            reduced_motion: false,
        };
        let preview = mgr.resolve_with(light_appearance);
        assert_eq!(preview.variant_used, Mode::Light);
        assert_eq!(mgr.version(), 0);

        mgr.set_appearance(light_appearance);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        assert_eq!(mgr.version(), 1);
    }

    #[test]
    fn classic_python_light_and_dark_themes_resolve_with_wcag_aa_contrast() {
        let dark = classic_dark();
        let light = classic_light();
        assert_eq!(dark.id.as_str(), names::CLASSIC_DARK);
        assert_eq!(light.id.as_str(), names::CLASSIC_LIGHT);
        assert_eq!(default_mode_for(&dark), Mode::Dark);
        assert_eq!(default_mode_for(&light), Mode::Light);

        let reg = ThemeRegistry::with_builtins();
        assert!(reg.contains(names::CLASSIC_DARK));
        assert!(reg.contains(names::CLASSIC_LIGHT));

        let mut mgr = ThemeManager::in_memory(Some(names::CLASSIC_DARK));
        assert_eq!(mgr.current_name(), names::CLASSIC_DARK);
        assert_eq!(mgr.resolved().variant_used, Mode::Dark);
        let dark_c = &mgr.resolved().tokens.color;
        let dark_ratio =
            craft_theme::contrast::contrast_ratio(dark_c.text.normal, dark_c.surface.panel);
        assert!(
            dark_ratio >= 4.5_f64,
            "Classic Dark text/panel contrast must meet WCAG AA (>= 4.5), got {dark_ratio:.2}"
        );
        assert_eq!(
            mgr.resolved_plot_colors().background,
            Color::from_rgb(0x24, 0x24, 0x24)
        );

        mgr.set_theme_by_name(names::CLASSIC_LIGHT).unwrap();
        assert_eq!(mgr.current_name(), names::CLASSIC_LIGHT);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        let light_c = &mgr.resolved().tokens.color;
        let light_ratio =
            craft_theme::contrast::contrast_ratio(light_c.text.normal, light_c.surface.panel);
        assert!(
            light_ratio >= 4.5_f64,
            "Classic Light text/panel contrast must meet WCAG AA (>= 4.5), got {light_ratio:.2}"
        );
        assert_eq!(
            mgr.resolved_plot_colors().background,
            Color::from_rgb(255, 255, 255)
        );
    }
}
