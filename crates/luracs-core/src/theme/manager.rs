#![allow(dead_code, reason = "theme API used by tests and staged UI")]

//! Application theming: compiled-in palettes, JSON/TOML/XML theme loading, and active theme state.
//!
//! - [`ThemeDefinition`] holds theme metadata, semantic UI colors, and optional plot overrides.
//! - [`ThemeRegistry`] maps theme names to definitions, layering disk files over compiled-in presets.
//! - [`ThemeManager`] owns the registry, active theme, monotonic version counter, and event queue.
//!
//! User themes loaded from `user_dir` shadow built-in themes with the same `meta.name`.
//! Colors must be `#rrggbb` or `#rrggbbaa` hex strings in XML; JSON and TOML also accept
//! `[r, g, b]` and `[r, g, b, a]` byte arrays.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use luracs_domain::Color;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned when loading or selecting themes.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Filesystem read error while opening a theme file or directory.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// JSON syntax or schema error.
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// TOML syntax or schema error.
    #[error("TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// XML syntax or schema error.
    #[error("XML: {0}")]
    Xml(String),
    /// File extension is not one of `.json`, `.toml`, or `.xml`.
    #[error("unsupported theme file format: {0}")]
    UnsupportedFormat(String),
    /// Invalid color literal.
    #[error("invalid colour: {0:?}")]
    BadColor(String),
    /// Requested theme name is not present in the registry.
    #[error("unknown theme: {0:?}")]
    UnknownTheme(String),
    /// Parse error annotated with the offending file path.
    #[error("{path}: {error}")]
    Load {
        /// Path of the theme file that failed to parse.
        path: PathBuf,
        /// Underlying parse error.
        error: Box<Self>,
    },
}

/// Convenience result alias for theme operations.
pub type ThemeResult<T> = std::result::Result<T, ThemeError>;

fn parse_hex(s: &str) -> Option<Color> {
    let s = s.strip_prefix('#').unwrap_or(s);
    match s.len() {
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some(Color::from_rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            let a = u8::from_str_radix(&s[6..8], 16).ok()?;
            Some(Color::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => None,
    }
}

/// Light or dark polarity of a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    /// Light background with dark foreground text.
    Light,
    /// Dark background with light foreground text.
    Dark,
}

/// Identifying metadata for a [`ThemeDefinition`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeMeta {
    /// Machine identifier, unique across the registry. Matches the filename
    /// stem by convention but does not have to.
    pub name: String,
    /// Optional human-friendly label for menus.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Light or dark polarity used by UI renderers.
    pub variant: Variant,
}

impl ThemeMeta {
    /// Returns [`Self::display_name`] when set, falling back to [`Self::name`].
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

/// Semantic UI colors from which renderer widget styles are derived.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeColors {
    /// Main window and panel background.
    #[serde(with = "crate::theme::serde_color::c")]
    pub background: Color,
    /// Secondary surfaces such as inputs and inactive widgets.
    #[serde(with = "crate::theme::serde_color::c")]
    pub surface: Color,
    /// Elevated or hovered surfaces.
    #[serde(with = "crate::theme::serde_color::c")]
    pub surface_raised: Color,
    /// Primary foreground text.
    #[serde(with = "crate::theme::serde_color::c")]
    pub text: Color,
    /// Secondary text, hints, and disabled labels.
    #[serde(with = "crate::theme::serde_color::c")]
    pub text_muted: Color,
    /// Primary action and focus accent.
    #[serde(with = "crate::theme::serde_color::c")]
    pub accent: Color,
    /// Hovered accent state.
    #[serde(with = "crate::theme::serde_color::c")]
    pub accent_hover: Color,
    /// Dividers and outlines.
    #[serde(with = "crate::theme::serde_color::c")]
    pub border: Color,
    /// Error status indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub error: Color,
    /// Warning status indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub warning: Color,
    /// Success status indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub success: Color,
}

/// Optional plot color overrides; omitted fields fall back to [`ThemeColors`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlotColors {
    /// Optional plot canvas background override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub background: Option<Color>,
    /// Optional plot grid line color override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub grid: Option<Color>,
    /// Optional plot axis and tick label color override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub axis: Option<Color>,
    /// Series color sequence; defaults to `accent`, `success`, `warning`, `error`, `text` when empty.
    #[serde(default)]
    #[serde(with = "crate::theme::serde_color::vec")]
    pub series: Vec<Color>,
}

/// Complete theme definition authored in JSON, TOML, or XML.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "theme")]
pub struct ThemeDefinition {
    /// Theme identifier, display label, and light/dark variant.
    pub meta: ThemeMeta,
    /// Semantic UI palette.
    pub colors: ThemeColors,
    /// Optional plot-specific overrides.
    #[serde(default)]
    pub plot: PlotColors,
}

impl ThemeDefinition {
    /// Resolves the effective plot palette by filling omitted [`PlotColors`] fields from [`Self::colors`].
    pub fn resolved_plot(&self) -> ResolvedPlotColors {
        let c = &self.colors;
        ResolvedPlotColors {
            background: self.plot.background.unwrap_or(c.background),
            grid: self.plot.grid.unwrap_or(c.surface_raised),
            axis: self.plot.axis.unwrap_or(c.text_muted),
            series: if self.plot.series.is_empty() {
                vec![c.accent, c.success, c.warning, c.error, c.text]
            } else {
                self.plot.series.to_vec()
            },
        }
    }
}

/// Fully resolved plot colors ready for retained plot widgets.
#[derive(Debug, Clone)]
pub struct ResolvedPlotColors {
    /// Plot canvas background color.
    pub background: Color,
    /// Plot grid line color.
    pub grid: Color,
    /// Plot axis and tick label color.
    pub axis: Color,
    /// Non-empty series color sequence.
    pub series: Vec<Color>,
}

/// Canonical built-in theme identifiers.
pub mod names {
    /// Plain light theme identifier.
    pub const LIGHT: &str = "light";
    /// Plain dark theme identifier.
    pub const DARK: &str = "dark";
    /// Catppuccin Latte (light) theme identifier.
    pub const CATPPUCCIN_LATTE: &str = "catppuccin-latte";
    /// Catppuccin Frappé (dark) theme identifier.
    pub const CATPPUCCIN_FRAPPE: &str = "catppuccin-frappe";
    /// Catppuccin Macchiato (dark) theme identifier.
    pub const CATPPUCCIN_MACCHIATO: &str = "catppuccin-macchiato";
    /// Catppuccin Mocha (dark) theme identifier.
    pub const CATPPUCCIN_MOCHA: &str = "catppuccin-mocha";
    /// Default theme identifier used when no preference is stored.
    pub const DEFAULT: &str = CATPPUCCIN_MOCHA;
}

/// Returns the built-in Catppuccin Latte (light) theme.
pub fn catppuccin_latte() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::CATPPUCCIN_LATTE.into(),
            display_name: Some("Catppuccin Latte".into()),
            variant: Variant::Light,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0xef, 0xf1, 0xf5, 255), // base
            surface: Color::from_rgba_unmultiplied(0xcc, 0xd0, 0xda, 255),    // surface0
            surface_raised: Color::from_rgba_unmultiplied(0xbc, 0xc0, 0xcc, 255), // surface1
            text: Color::from_rgba_unmultiplied(0x4c, 0x4f, 0x69, 255),
            text_muted: Color::from_rgba_unmultiplied(0x6c, 0x6f, 0x85, 255), // subtext0
            accent: Color::from_rgba_unmultiplied(0x88, 0x39, 0xef, 255),     // mauve
            accent_hover: Color::from_rgba_unmultiplied(0x72, 0x87, 0xfd, 255), // lavender
            border: Color::from_rgba_unmultiplied(0xac, 0xb0, 0xbe, 255),     // surface2
            error: Color::from_rgba_unmultiplied(0xd2, 0x0f, 0x39, 255),
            warning: Color::from_rgba_unmultiplied(0xdf, 0x8e, 0x1d, 255),
            success: Color::from_rgba_unmultiplied(0x40, 0xa0, 0x2b, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Returns the built-in Catppuccin Frappé (dark) theme.
pub fn catppuccin_frappe() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::CATPPUCCIN_FRAPPE.into(),
            display_name: Some("Catppuccin Frappé".into()),
            variant: Variant::Dark,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0x30, 0x34, 0x46, 255), // base
            surface: Color::from_rgba_unmultiplied(0x41, 0x45, 0x59, 255),    // surface0
            surface_raised: Color::from_rgba_unmultiplied(0x51, 0x56, 0x70, 255), // surface1
            text: Color::from_rgba_unmultiplied(0xc6, 0xd0, 0xf5, 255),
            text_muted: Color::from_rgba_unmultiplied(0xa5, 0xad, 0xce, 255), // subtext0
            accent: Color::from_rgba_unmultiplied(0xca, 0x9e, 0xe6, 255),     // mauve
            accent_hover: Color::from_rgba_unmultiplied(0xba, 0xbb, 0xf5, 255), // lavender
            border: Color::from_rgba_unmultiplied(0x62, 0x68, 0x7e, 255),     // surface2
            error: Color::from_rgba_unmultiplied(0xe7, 0x82, 0x84, 255),
            warning: Color::from_rgba_unmultiplied(0xe5, 0xc8, 0x90, 255),
            success: Color::from_rgba_unmultiplied(0xa6, 0xd1, 0x89, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Returns the built-in Catppuccin Macchiato (dark) theme.
pub fn catppuccin_macchiato() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::CATPPUCCIN_MACCHIATO.into(),
            display_name: Some("Catppuccin Macchiato".into()),
            variant: Variant::Dark,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0x24, 0x27, 0x3a, 255), // base
            surface: Color::from_rgba_unmultiplied(0x36, 0x3a, 0x4f, 255),
            surface_raised: Color::from_rgba_unmultiplied(0x49, 0x4d, 0x64, 255),
            text: Color::from_rgba_unmultiplied(0xca, 0xd3, 0xf5, 255),
            text_muted: Color::from_rgba_unmultiplied(0xa5, 0xad, 0xcb, 255),
            accent: Color::from_rgba_unmultiplied(0xc6, 0xa0, 0xf6, 255),
            accent_hover: Color::from_rgba_unmultiplied(0xb7, 0xbd, 0xf8, 255),
            border: Color::from_rgba_unmultiplied(0x5b, 0x60, 0x78, 255),
            error: Color::from_rgba_unmultiplied(0xed, 0x87, 0x96, 255),
            warning: Color::from_rgba_unmultiplied(0xee, 0xd4, 0x9f, 255),
            success: Color::from_rgba_unmultiplied(0xa6, 0xda, 0x95, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Returns the built-in Catppuccin Mocha (dark) theme.
pub fn catppuccin_mocha() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::CATPPUCCIN_MOCHA.into(),
            display_name: Some("Catppuccin Mocha".into()),
            variant: Variant::Dark,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0x1e, 0x1e, 0x2e, 255),
            surface: Color::from_rgba_unmultiplied(0x31, 0x32, 0x44, 255),
            surface_raised: Color::from_rgba_unmultiplied(0x45, 0x47, 0x5a, 255),
            text: Color::from_rgba_unmultiplied(0xcd, 0xd6, 0xf4, 255),
            text_muted: Color::from_rgba_unmultiplied(0xa6, 0xad, 0xc8, 255),
            accent: Color::from_rgba_unmultiplied(0xcb, 0xa6, 0xf7, 255),
            accent_hover: Color::from_rgba_unmultiplied(0xb4, 0xbe, 0xfe, 255),
            border: Color::from_rgba_unmultiplied(0x58, 0x5b, 0x70, 255),
            error: Color::from_rgba_unmultiplied(0xf3, 0x8b, 0xa8, 255),
            warning: Color::from_rgba_unmultiplied(0xf9, 0xe2, 0xaf, 255),
            success: Color::from_rgba_unmultiplied(0xa6, 0xe3, 0xa1, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Returns the built-in plain Light theme.
pub fn light() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::LIGHT.into(),
            display_name: Some("Light".into()),
            variant: Variant::Light,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0xff, 0xff, 0xff, 255),
            surface: Color::from_rgba_unmultiplied(0xf2, 0xf2, 0xf2, 255),
            surface_raised: Color::from_rgba_unmultiplied(0xe6, 0xe6, 0xe6, 255),
            text: Color::from_rgba_unmultiplied(0x1a, 0x1a, 0x1a, 255),
            text_muted: Color::from_rgba_unmultiplied(0x66, 0x66, 0x66, 255),
            accent: Color::from_rgba_unmultiplied(0x1e, 0x66, 0xf5, 255),
            accent_hover: Color::from_rgba_unmultiplied(0x00, 0x4f, 0xd4, 255),
            border: Color::from_rgba_unmultiplied(0xcc, 0xcc, 0xcc, 255),
            error: Color::from_rgba_unmultiplied(0xc6, 0x28, 0x28, 255),
            warning: Color::from_rgba_unmultiplied(0xb2, 0x6a, 0x00, 255),
            success: Color::from_rgba_unmultiplied(0x2e, 0x7d, 0x32, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Returns the built-in plain Dark theme.
pub fn dark() -> ThemeDefinition {
    ThemeDefinition {
        meta: ThemeMeta {
            name: names::DARK.into(),
            display_name: Some("Dark".into()),
            variant: Variant::Dark,
        },
        colors: ThemeColors {
            background: Color::from_rgba_unmultiplied(0x12, 0x12, 0x12, 255),
            surface: Color::from_rgba_unmultiplied(0x1e, 0x1e, 0x1e, 255),
            surface_raised: Color::from_rgba_unmultiplied(0x2a, 0x2a, 0x2a, 255),
            text: Color::from_rgba_unmultiplied(0xe8, 0xe8, 0xe8, 255),
            text_muted: Color::from_rgba_unmultiplied(0x99, 0x99, 0x99, 255),
            accent: Color::from_rgba_unmultiplied(0x64, 0xb5, 0xf6, 255),
            accent_hover: Color::from_rgba_unmultiplied(0x9a, 0xd2, 0xff, 255),
            border: Color::from_rgba_unmultiplied(0x3a, 0x3a, 0x3a, 255),
            error: Color::from_rgba_unmultiplied(0xef, 0x53, 0x50, 255),
            warning: Color::from_rgba_unmultiplied(0xff, 0xb7, 0x4d, 255),
            success: Color::from_rgba_unmultiplied(0x81, 0xc7, 0x84, 255),
        },
        plot: PlotColors::default(),
    }
}

/// Supported serialization formats for on-disk theme files.
#[derive(Debug, Clone, Copy)]
pub enum ThemeFormat {
    /// JSON (`.json`).
    Json,
    /// TOML (`.toml`).
    Toml,
    /// XML (`.xml`).
    Xml,
}

impl ThemeFormat {
    fn from_path(p: &Path) -> Option<Self> {
        match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            "xml" => Some(Self::Xml),
            _ => None,
        }
    }

    fn parse(self, text: &str) -> ThemeResult<ThemeDefinition> {
        match self {
            Self::Json => Ok(serde_json::from_str(text)?),
            Self::Toml => Ok(toml::from_str(text)?),
            Self::Xml => quick_xml::de::from_str(text).map_err(|e| ThemeError::Xml(e.to_string())),
        }
    }
}

/// Loads a [`ThemeDefinition`] from `path`, selecting the parser from the file extension.
///
/// # Errors
///
/// Returns [`ThemeError::UnsupportedFormat`] if the extension is not `.json`, `.toml`, or `.xml`,
/// [`ThemeError::Io`] if reading the file fails, or [`ThemeError::Load`] wrapping the format error
/// if parsing fails.
pub fn load_theme_file(path: &Path) -> ThemeResult<ThemeDefinition> {
    let format = ThemeFormat::from_path(path)
        .ok_or_else(|| ThemeError::UnsupportedFormat(path.display().to_string()))?;
    let text = std::fs::read_to_string(path)?;
    format.parse(&text).map_err(|error| ThemeError::Load {
        path: path.to_path_buf(),
        error: Box::new(error),
    })
}

/// Ordered map of theme identifiers to [`ThemeDefinition`] values.
#[derive(Default)]
pub struct ThemeRegistry {
    themes: HashMap<String, ThemeDefinition>,
    /// Insertion order preserved for menu display; replacements keep their slot.
    order: Vec<String>,
}

impl ThemeRegistry {
    /// Creates a registry pre-populated with all six compiled-in themes.
    pub fn with_builtins() -> Self {
        let mut r = Self::default();
        for t in [
            light(),
            dark(),
            catppuccin_latte(),
            catppuccin_frappe(),
            catppuccin_macchiato(),
            catppuccin_mocha(),
        ] {
            r.register(t);
        }
        r
    }

    /// Inserts or replaces a theme, preserving its display position when replacing an existing name.
    pub fn register(&mut self, theme: ThemeDefinition) {
        let name = theme.meta.name.clone();
        if !self.themes.contains_key(&name) {
            self.order.push(name.clone());
        }
        self.themes.insert(name, theme);
    }

    /// Looks up a registered theme by its machine identifier.
    pub fn get(&self, name: &str) -> Option<&ThemeDefinition> {
        self.themes.get(name)
    }

    /// Returns `true` if a theme with `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.themes.contains_key(name)
    }

    /// Iterates over all registered themes in display order.
    pub fn iter(&self) -> impl Iterator<Item = &ThemeDefinition> {
        self.order.iter().filter_map(|n| self.themes.get(n))
    }

    /// Iterates over registered theme identifiers in display order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    /// Returns the number of registered themes.
    pub fn len(&self) -> usize {
        self.themes.len()
    }

    /// Returns `true` when no themes are registered.
    pub fn is_empty(&self) -> bool {
        self.themes.is_empty()
    }

    /// Scans `dir` for `.json`, `.toml`, and `.xml` files and registers each valid theme.
    ///
    /// Missing directories are ignored. Individual file failures are collected and returned
    /// without aborting loading of the remaining files.
    pub fn load_dir(&mut self, dir: &Path) -> Vec<ThemeError> {
        let mut errors = Vec::new();
        let entries = match std::fs::read_dir(dir) {
            Ok(it) => it,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return errors,
            Err(e) => {
                errors.push(ThemeError::Io(e));
                return errors;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if ThemeFormat::from_path(&path).is_none() {
                continue;
            }
            match load_theme_file(&path) {
                Ok(theme) => self.register(theme),
                Err(e) => errors.push(e),
            }
        }
        errors
    }
}

/// Events emitted by [`ThemeManager`] when the active theme changes.
#[derive(Debug, Clone)]
pub enum ThemeManagerEvent {
    /// Emitted on every successful [`ThemeManager::set_theme_by_name`] or [`ThemeManager::refresh_current`].
    ThemeChanged {
        /// Identifier of the newly active theme.
        name: String,
    },
}

/// Manages the active theme, theme registry, version counter, and change events.
///
/// # Examples
///
/// ```
/// use luracs_core::theme::{ThemeManager, names};
///
/// let mut mgr = ThemeManager::new("/nonexistent/builtin", "/nonexistent/user", None);
/// assert_eq!(mgr.current_name(), names::DEFAULT);
/// assert_eq!(mgr.version(), 0);
///
/// mgr.set_theme_by_name(names::LIGHT)?;
/// assert_eq!(mgr.current_name(), names::LIGHT);
/// assert_eq!(mgr.version(), 1);
/// assert_eq!(mgr.drain_events().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ThemeManager {
    registry: ThemeRegistry,
    current: ThemeDefinition,
    version: u64,
    builtin_dir: PathBuf,
    user_dir: PathBuf,
    events: VecDeque<ThemeManagerEvent>,
}

impl ThemeManager {
    /// Builds a manager with compiled-in themes plus any themes discovered in `builtin_dir` and `user_dir`.
    ///
    /// Resolves `preferred` if present in the registry; otherwise falls back to [`names::DEFAULT`]
    /// and then to the first registered theme. Call [`Self::set_theme_by_name`] or
    /// [`Self::refresh_current`] to bump [`Self::version`] and emit a change event.
    pub fn new(
        builtin_dir: impl Into<PathBuf>,
        user_dir: impl Into<PathBuf>,
        preferred: Option<&str>,
    ) -> Self {
        let builtin_dir = builtin_dir.into();
        let user_dir = user_dir.into();

        // INVARIANT: Precedence is compiled-in < `builtin_dir` < `user_dir`; later
        // registrations overwrite earlier ones in place while keeping menu slot order.
        let mut registry = ThemeRegistry::with_builtins();
        for err in registry.load_dir(&builtin_dir) {
            tracing::warn!("built-in theme: {err}");
        }
        for err in registry.load_dir(&user_dir) {
            tracing::warn!("user theme: {err}");
        }

        let current = preferred
            .and_then(|n| registry.get(n).cloned())
            .or_else(|| registry.get(names::DEFAULT).cloned())
            .or_else(|| registry.iter().next().cloned())
            .unwrap_or_else(catppuccin_mocha);

        tracing::debug!(
            active = %current.meta.name,
            total_themes = registry.len(),
            "Initialized theme manager"
        );

        Self {
            registry,
            current,
            version: 0,
            builtin_dir,
            user_dir,
            events: VecDeque::new(),
        }
    }

    /// Returns the currently active [`ThemeDefinition`].
    pub const fn current(&self) -> &ThemeDefinition {
        &self.current
    }

    /// Returns the machine identifier of the currently active theme.
    pub fn current_name(&self) -> &str {
        &self.current.meta.name
    }

    /// Returns a monotonic version counter incremented by [`Self::set_theme_by_name`] and [`Self::refresh_current`].
    ///
    /// Retained widgets compare a cached version against this value to detect theme changes.
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Returns the underlying [`ThemeRegistry`].
    pub const fn registry(&self) -> &ThemeRegistry {
        &self.registry
    }

    /// Returns the directory scanned for shipped built-in theme files.
    pub fn builtin_dir(&self) -> &Path {
        &self.builtin_dir
    }

    /// Returns the directory scanned for user-authored theme overrides.
    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    /// Drains and returns all pending [`ThemeManagerEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<ThemeManagerEvent> {
        self.events.drain(..).collect()
    }

    /// Activates the theme named `name`, bumps [`Self::version`], and emits [`ThemeManagerEvent::ThemeChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError::UnknownTheme`] if `name` is not present in the registry.
    pub fn set_theme_by_name(&mut self, name: &str) -> ThemeResult<()> {
        let theme = self
            .registry
            .get(name)
            .cloned()
            .ok_or_else(|| ThemeError::UnknownTheme(name.to_string()))?;
        self.current = theme;
        // INVARIANT: Bump `version` on every active-theme change so retained widgets invalidate caches.
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.meta.name.clone(),
        });
        Ok(())
    }

    /// Refreshes the active theme definition from the registry (for example after [`Self::reload`]),
    /// bumps [`Self::version`], and emits [`ThemeManagerEvent::ThemeChanged`].
    ///
    /// # Errors
    ///
    /// Currently infallible; retains [`ThemeResult`] for interface parity with [`Self::set_theme_by_name`].
    pub fn refresh_current(&mut self) -> ThemeResult<()> {
        let name = self.current.meta.name.clone();
        let current = self
            .registry
            .get(&name)
            .cloned()
            .unwrap_or_else(|| self.current.clone());
        self.current = current;
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.meta.name.clone(),
        });
        Ok(())
    }

    /// Rescans both theme directories, preserving compiled-in themes and returning any per-file errors.
    pub fn reload(&mut self) -> Vec<ThemeError> {
        // INVARIANT: Precedence is compiled-in < `builtin_dir` < `user_dir`; later
        // registrations overwrite earlier ones in place while keeping menu slot order.
        let mut registry = ThemeRegistry::with_builtins();
        let mut errors = registry.load_dir(&self.builtin_dir);
        errors.extend(registry.load_dir(&self.user_dir));
        self.registry = registry;
        errors
    }

    fn emit(&mut self, ev: ThemeManagerEvent) {
        self.events.push_back(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtins_registry_file_loading_and_manager() {
        let builtins = [
            catppuccin_latte(),
            catppuccin_frappe(),
            catppuccin_macchiato(),
            catppuccin_mocha(),
            light(),
            dark(),
        ];
        for t in &builtins {
            assert!(!t.meta.label().is_empty());
            drop(t.resolved_plot());
        }

        let default_name = catppuccin_mocha().meta.name;
        let light_name = catppuccin_latte().meta.name;
        let reg = ThemeRegistry::with_builtins();
        assert!(!reg.is_empty());
        assert_eq!(reg.len(), 6);
        assert!(reg.contains(&default_name));
        assert_eq!(reg.iter().count(), 6);
        assert_eq!(reg.names().count(), 6);

        let dir = std::env::temp_dir().join("luracs_test_themes");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        // Serialize a built-in theme to JSON and TOML, plus a bad file & unsupported ext
        let mut custom = catppuccin_mocha();
        custom.meta.name = "custom-json".into();
        custom.meta.display_name = Some("Custom JSON".into());
        let json_path = dir.join("custom.json");
        std::fs::write(&json_path, serde_json::to_string_pretty(&custom).unwrap()).unwrap();
        let loaded_json = load_theme_file(&json_path).unwrap();
        assert_eq!(loaded_json.meta.label(), "Custom JSON");

        let toml_path = dir.join("custom.toml");
        std::fs::write(&toml_path, toml::to_string(&custom).unwrap()).unwrap();
        drop(load_theme_file(&toml_path));

        let bad_ext = dir.join("ignored.txt");
        std::fs::write(&bad_ext, "hi").unwrap();
        assert!(matches!(
            load_theme_file(&bad_ext),
            Err(ThemeError::UnsupportedFormat(_))
        ));

        let bad_json = dir.join("broken.json");
        std::fs::write(&bad_json, "{not-json").unwrap();
        assert!(matches!(
            load_theme_file(&bad_json),
            Err(ThemeError::Load { .. })
        ));

        let bad_toml = dir.join("broken.toml");
        std::fs::write(&bad_toml, "not = [toml").unwrap();
        assert!(matches!(
            load_theme_file(&bad_toml),
            Err(ThemeError::Load { .. })
        ));

        let bad_xml = dir.join("broken.xml");
        std::fs::write(&bad_xml, "<bad").unwrap();
        assert!(matches!(
            load_theme_file(&bad_xml),
            Err(ThemeError::Load { .. })
        ));

        assert!(matches!(
            load_theme_file(&dir.join("missing.json")),
            Err(ThemeError::Io(_))
        ));

        // Bad hex color via JSON
        assert!(parse_hex("#112233").is_some());
        assert!(parse_hex("#11223344").is_some());
        assert!(parse_hex("zzzz").is_none());

        // ThemeManager lifecycle
        let mut mgr = ThemeManager::new(&dir, &dir, Some("custom-json"));
        assert_eq!(mgr.current_name(), "custom-json");
        assert_eq!(mgr.version(), 0);
        assert_eq!(mgr.builtin_dir(), dir.as_path());
        assert_eq!(mgr.user_dir(), dir.as_path());
        assert!(mgr.registry().contains("custom-json"));

        mgr.refresh_current().unwrap();
        assert_eq!(mgr.version(), 1);

        mgr.set_theme_by_name(&light_name).unwrap();
        assert!(matches!(
            mgr.set_theme_by_name("no-such-theme"),
            Err(ThemeError::UnknownTheme(_))
        ));

        assert_eq!(mgr.current().meta.name, light_name);
        assert_eq!(mgr.version(), 2);
        assert_eq!(mgr.drain_events().len(), 2);

        let reload_errs = mgr.reload();
        assert!(!reload_errs.is_empty()); // broken.{json,toml,xml} reported without aborting

        drop(std::fs::remove_dir_all(&dir));
    }
}
