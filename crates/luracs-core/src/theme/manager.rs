//! Built-in `LuRaCs` presets, Craft theme store integration, and [`ThemeManager`].
//!
//! [`craft_theme::ThemeDef`], [`craft_theme::Resolved`], and [`craft_theme_store::Store`] form the
//! single source of truth for built-in and user themes. [`ThemeManager`] registers `LuRaCs`'s
//! compiled-in Catppuccin Mocha and Catppuccin Latte presets alongside [`craft_theme::builtins`],
//! loads user library themes and persists selections via [`craft_theme_store::Store`] opened at
//! `<config>/themes` ([`craft_theme_store::SuiteDir::at`]) or in memory for tests
//! ([`craft_theme_store::SuiteDir::memory`]), and tracks a monotonic [`ThemeManager::version`]
//! counter so retained plot widgets know when to rebuild cached styles.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;

use craft_theme::{
    Appearance, ColorToken, Contrast, ContrastIntent, Mode, ModePins, ModeSeeds, Pins, Resolved,
    Rgba, Seeds, Size, Status, TextSize, ThemeDef, ThemeId, Variants,
};
use craft_theme_store::{Scope, SelectionChange, Store, StoreOptions, SuiteDir};
use luracs_domain::Color;
use thiserror::Error;

/// Fully resolved plot colors ready for retained plot widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPlotColors {
    /// Effective plot canvas background color.
    pub background: Color,
    /// Effective plot grid line color.
    pub grid: Color,
    /// Effective plot axis and tick color.
    pub axis: Color,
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

/// Convenience result alias for theme operations.
pub type ThemeResult<T> = std::result::Result<T, ThemeError>;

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
    themes: HashMap<String, ThemeDef>,
    order: Vec<String>,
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
    store: Store,
    registry: ThemeRegistry,
    current: ThemeDef,
    appearance: Appearance,
    resolved: Resolved,
    version: u64,
    events: VecDeque<ThemeManagerEvent>,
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

/// Converts a [`Color`] into a [`craft_theme::Rgba`].
#[must_use]
pub const fn color_to_rgba(c: Color) -> Rgba {
    Rgba([c.r, c.g, c.b, c.a])
}

/// Converts a [`craft_theme::Rgba`] into a [`Color`].
#[must_use]
pub const fn rgba_to_color(c: Rgba) -> Color {
    Color::from_rgba_unmultiplied(c.0[0], c.0[1], c.0[2], c.0[3])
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

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba([r, g, b, 255])
}

struct PresetPalette {
    background: Rgba,
    surface: Rgba,
    surface_raised: Rgba,
    text: Rgba,
    text_muted: Rgba,
    accent: Rgba,
    accent_hover: Rgba,
    border: Rgba,
    error: Rgba,
    warning: Rgba,
    success: Rgba,
}

fn blend_rgba(base: Rgba, tint: Rgba, t: f32) -> Rgba {
    let mix = |a: u8, b: u8| -> u8 {
        f32::mul_add(f32::from(b), t, f32::from(a) * (1.0 - t))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Rgba([
        mix(base.0[0], tint.0[0]),
        mix(base.0[1], tint.0[1]),
        mix(base.0[2], tint.0[2]),
        255,
    ])
}

fn build_preset_theme(id: &str, name: &str, dark: bool, p: &PresetPalette) -> ThemeDef {
    let status_bg = |c: Rgba| blend_rgba(p.surface, c, 0.16);
    let status_border = |c: Rgba| blend_rgba(p.border, c, 0.45);
    let pins = Pins::from_iter([
        (ColorToken::SurfaceBackground, p.background),
        (ColorToken::SurfacePanel, p.background),
        (ColorToken::SurfaceSunken, p.surface),
        (ColorToken::SurfaceRaised, p.surface_raised),
        (ColorToken::SurfaceControl, p.surface),
        (ColorToken::TextNormal, p.text),
        (ColorToken::TextMuted, p.text_muted),
        (ColorToken::AccentFill, p.accent),
        (ColorToken::AccentFillHover, p.accent_hover),
        (ColorToken::LineBorder, p.border),
        (ColorToken::StatusBadText, p.error),
        (ColorToken::StatusBadSoft, status_bg(p.error)),
        (ColorToken::StatusBadBorder, status_border(p.error)),
        (ColorToken::StatusBadSolid, p.error),
        (ColorToken::StatusWarnText, p.warning),
        (ColorToken::StatusWarnSoft, status_bg(p.warning)),
        (ColorToken::StatusWarnBorder, status_border(p.warning)),
        (ColorToken::StatusWarnSolid, p.warning),
        (ColorToken::StatusGoodText, p.success),
        (ColorToken::StatusGoodSoft, status_bg(p.success)),
        (ColorToken::StatusGoodBorder, status_border(p.success)),
        (ColorToken::StatusGoodSolid, p.success),
        (ColorToken::StatusInfoText, p.accent),
        (ColorToken::StatusInfoSoft, status_bg(p.accent)),
        (ColorToken::StatusInfoBorder, status_border(p.accent)),
        (ColorToken::StatusInfoSolid, p.accent),
        (ColorToken::StateHover, p.surface_raised),
    ]);
    let (variants, mode_pins) = if dark {
        (
            Variants::DarkOnly,
            ModePins {
                light: Pins::default(),
                dark: pins,
            },
        )
    } else {
        (
            Variants::LightOnly,
            ModePins {
                light: pins,
                dark: Pins::default(),
            },
        )
    };
    // INVARIANT: Compiled-in preset IDs in `names::*` are static lowercase-kebab identifiers
    // guaranteed to satisfy `ThemeId::parse`.
    let theme_id = ThemeId::parse(id)
        .unwrap_or_else(|_| unreachable!("compiled-in preset ID must be a valid ThemeId"));
    ThemeDef {
        id: theme_id,
        name: name.to_string(),
        version: 1,
        based_on: None,
        author: None,
        description: None,
        seeds: Seeds {
            neutral: p.background,
            accent: p.accent,
            status: Status {
                good: p.success,
                warn: p.warning,
                bad: p.error,
                info: p.accent,
            },
        },
        mode_seeds: ModeSeeds::default(),
        shape: None,
        variants,
        pins: mode_pins,
        high_contrast: ModePins::default(),
        contrast_intent: ContrastIntent::Standard,
        icon_pack: None,
        app_icons: None,
        apps: BTreeMap::new(),
    }
}

/// Returns the built-in Catppuccin Mocha dark [`craft_theme::ThemeDef`].
#[must_use]
pub fn catppuccin_mocha() -> ThemeDef {
    build_preset_theme(
        names::CATPPUCCIN_MOCHA,
        "Catppuccin Mocha",
        true,
        &PresetPalette {
            background: rgb(0x1e, 0x1e, 0x2e),
            surface: rgb(0x31, 0x32, 0x44),
            surface_raised: rgb(0x45, 0x47, 0x5a),
            text: rgb(0xcd, 0xd6, 0xf4),
            text_muted: rgb(0xa6, 0xad, 0xc8),
            accent: rgb(0xcb, 0xa6, 0xf7),
            accent_hover: rgb(0xb4, 0xbe, 0xfe),
            border: rgb(0x58, 0x5b, 0x70),
            error: rgb(0xf3, 0x8b, 0xa8),
            warning: rgb(0xf9, 0xe2, 0xaf),
            success: rgb(0xa6, 0xe3, 0xa1),
        },
    )
}

/// Returns the built-in Catppuccin Latte light [`craft_theme::ThemeDef`].
#[must_use]
pub fn catppuccin_latte() -> ThemeDef {
    build_preset_theme(
        names::CATPPUCCIN_LATTE,
        "Catppuccin Latte",
        false,
        &PresetPalette {
            background: rgb(0xef, 0xf1, 0xf5),
            surface: rgb(0xcc, 0xd0, 0xda),
            surface_raised: rgb(0xbc, 0xc0, 0xcc),
            text: rgb(0x4c, 0x4f, 0x69),
            text_muted: rgb(0x6c, 0x6f, 0x85),
            accent: rgb(0x88, 0x39, 0xef),
            accent_hover: rgb(0x72, 0x87, 0xfd),
            border: rgb(0xac, 0xb0, 0xbe),
            error: rgb(0xd2, 0x0f, 0x39),
            warning: rgb(0xdf, 0x8e, 0x1d),
            success: rgb(0x40, 0xa0, 0x2b),
        },
    )
}

/// Returns the built-in Classic Dark [`craft_theme::ThemeDef`] ported from the legacy
/// Python Qt dark palette (`#28282d` charcoal surfaces with `#64a0dc` steel-blue accent).
#[must_use]
pub fn classic_dark() -> ThemeDef {
    build_preset_theme(
        names::CLASSIC_DARK,
        "Classic Dark",
        true,
        &PresetPalette {
            background: rgb(40, 40, 45),
            surface: rgb(30, 30, 35),
            surface_raised: rgb(55, 55, 60),
            text: rgb(220, 220, 220),
            text_muted: rgb(150, 150, 155),
            accent: rgb(100, 160, 220),
            accent_hover: rgb(122, 178, 232),
            border: rgb(70, 70, 75),
            error: rgb(0xef, 0x53, 0x50),
            warning: rgb(0xf5, 0x9e, 0x0b),
            success: rgb(0x4c, 0xaf, 0x50),
        },
    )
}

/// Returns the built-in Classic Light [`craft_theme::ThemeDef`] ported from the legacy
/// Python Qt light theme (`#ffffff` white background, crisp dark ink, and `#2a82da` blue accent).
#[must_use]
pub fn classic_light() -> ThemeDef {
    build_preset_theme(
        names::CLASSIC_LIGHT,
        "Classic Light",
        false,
        &PresetPalette {
            background: rgb(255, 255, 255),
            surface: rgb(242, 242, 242),
            surface_raised: rgb(228, 228, 228),
            text: rgb(17, 17, 17),
            text_muted: rgb(85, 85, 85),
            accent: rgb(42, 130, 218),
            accent_hover: rgb(29, 110, 194),
            border: rgb(200, 200, 200),
            error: rgb(0xd3, 0x2f, 0x2f),
            warning: rgb(0xd9, 0x77, 0x06),
            success: rgb(0x2e, 0x7d, 0x32),
        },
    )
}

/// Returns `LuRaCs`'s compiled-in [`craft_theme::ThemeDef`] presets.
#[must_use]
pub fn luracs_builtins() -> Vec<ThemeDef> {
    vec![
        catppuccin_mocha(),
        catppuccin_latte(),
        classic_dark(),
        classic_light(),
    ]
}

impl ResolvedPlotColors {
    /// Derives [`ResolvedPlotColors`] directly from a [`craft_theme::Resolved`] token set.
    #[must_use]
    pub fn from_resolved(resolved: &Resolved) -> Self {
        let c = &resolved.tokens.color;
        Self {
            background: rgba_to_color(c.surface.canvas),
            grid: rgba_to_color(c.overlay.grid),
            axis: rgba_to_color(c.text.muted),
            series: c.data.series.iter().copied().map(rgba_to_color).collect(),
        }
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
        self.order.iter().filter_map(|n| self.themes.get(n))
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
        let id = theme.id.as_str().to_string();
        if !self.themes.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.themes.insert(id, theme);
    }

    /// Constructs a [`ThemeRegistry`] pre-populated with `LuRaCs`'s presets and all
    /// [`craft_theme::builtins`] themes.
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut r = Self::default();
        for def in luracs_builtins() {
            r.register(def);
        }
        for def in craft_theme::builtins() {
            r.register(def.clone());
        }
        r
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
    pub fn new(themes_dir: impl Into<PathBuf>, preferred: Option<&str>) -> Self {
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
            .and_then(|n| registry.get(n).cloned())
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
            store,
            registry,
            current,
            appearance,
            resolved,
            version: 0,
            events: VecDeque::new(),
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
            name: self.current.id.as_str().to_string(),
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

    /// Returns the cached [`craft_theme::Resolved`] tokens for the active theme and appearance.
    #[must_use]
    pub const fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// Resolves the active theme for an explicit [`craft_theme::Appearance`] without
    /// mutating manager state.
    #[must_use]
    pub fn resolve_with(&self, appearance: Appearance) -> Resolved {
        craft_theme::resolve(&self.current, appearance, None)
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
            name: self.current.id.as_str().to_string(),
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
            .ok_or_else(|| ThemeError::UnknownTheme(name.to_string()))?;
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
            name: self.current.id.as_str().to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_registry_store_persistence_and_manager_lifecycle() {
        let mocha = catppuccin_mocha();
        let latte = catppuccin_latte();
        assert_eq!(mocha.id.as_str(), names::CATPPUCCIN_MOCHA);
        assert_eq!(latte.id.as_str(), names::CATPPUCCIN_LATTE);
        assert_eq!(default_mode_for(&mocha), Mode::Dark);
        assert_eq!(default_mode_for(&latte), Mode::Light);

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

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_craft_theme_store_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        // Persist a custom user theme via `craft_theme_store::Store` and reload into `ThemeManager`.
        let mut custom = catppuccin_mocha();
        custom.id = ThemeId::parse("user-custom").unwrap();
        custom.name = "User Custom".into();
        let mut seed_store = Store::open(&SuiteDir::at(&dir), StoreOptions::new("luracs-test"));
        let custom_file = craft_theme::format::to_file(&custom).unwrap();
        let custom_json = craft_theme::format::write(&custom_file).unwrap();
        seed_store.import(custom_json.as_bytes(), false).unwrap();

        let mut mgr = ThemeManager::new(&dir, Some("user-custom"));
        assert_eq!(mgr.current_name(), "user-custom");
        assert_eq!(mgr.version(), 0);
        assert_eq!(mgr.store().dir(), Some(dir.clone()));
        assert!(mgr.registry().contains("user-custom"));
        assert!(!mgr.resolved_plot_colors().series.is_empty());

        mgr.refresh_current().unwrap();
        assert_eq!(mgr.version(), 1);

        mgr.set_theme_by_name(names::CATPPUCCIN_LATTE).unwrap();
        assert!(matches!(
            mgr.set_theme_by_name("no-such-theme"),
            Err(ThemeError::UnknownTheme(_))
        ));
        assert_eq!(mgr.current_name(), names::CATPPUCCIN_LATTE);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        assert_eq!(mgr.version(), 2);

        // Switching to a Craft built-in persists into `store` and resolves cleanly.
        mgr.set_theme_by_name("craft.graphite").unwrap();
        assert_eq!(mgr.current_name(), "craft.graphite");
        assert_eq!(mgr.version(), 3);
        assert_eq!(
            mgr.store()
                .accepted()
                .suite
                .theme_dark
                .as_ref()
                .map(ThemeId::as_str),
            Some("craft.graphite")
        );
        assert_eq!(mgr.drain_events().len(), 3);

        assert!(mgr.reload().is_empty());
        assert!(mgr.registry().contains("user-custom"));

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
            dark_ratio >= 4.5,
            "Classic Dark text/panel contrast must meet WCAG AA (>= 4.5), got {dark_ratio:.2}"
        );
        assert_eq!(mgr.resolved_plot_colors().background, Color::from_rgb(40, 40, 45));

        mgr.set_theme_by_name(names::CLASSIC_LIGHT).unwrap();
        assert_eq!(mgr.current_name(), names::CLASSIC_LIGHT);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        let light_c = &mgr.resolved().tokens.color;
        let light_ratio =
            craft_theme::contrast::contrast_ratio(light_c.text.normal, light_c.surface.panel);
        assert!(
            light_ratio >= 4.5,
            "Classic Light text/panel contrast must meet WCAG AA (>= 4.5), got {light_ratio:.2}"
        );
        assert_eq!(
            mgr.resolved_plot_colors().background,
            Color::from_rgb(255, 255, 255)
        );
    }
}
