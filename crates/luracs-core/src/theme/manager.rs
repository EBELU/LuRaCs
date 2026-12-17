#![allow(dead_code, reason = "theme API used by tests and staged UI")]

//! Built-in palettes, Craft theme store integration, disk-loaded user themes (JSON/TOML/XML),
//! and [`ThemeManager`].
//!
//! [`ThemeManager`] is backed by [`craft_theme`] and [`craft_theme_store::Store`] opened at
//! `<config>/themes` (via [`craft_theme_store::SuiteDir::at`]) or in memory for tests
//! ([`craft_theme_store::SuiteDir::memory`]). Compiled-in `LuRaCs` presets, all
//! [`craft_theme::builtins`], Craft user library themes, and legacy `.{json,toml,xml}` themes
//! resolve to [`craft_theme::Resolved`] and [`ResolvedPlotColors`]. [`ThemeManager`] tracks a
//! monotonic [`ThemeManager::version`] counter so retained plot widgets know when to rebuild
//! cached styles.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};

use craft_theme::{
    Appearance, ColorToken, Contrast, ContrastIntent, Mode, ModePins, ModeSeeds, Pins, Resolved,
    Rgba, Seeds, Size, Status, TextSize, ThemeDef, ThemeId, Variants,
};
use craft_theme_store::{SelectionChange, Store, StoreOptions, SuiteDir};
use luracs_domain::Color;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Optional plot color overrides; omitted fields fall back to [`ThemeColors`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlotColors {
    /// Optional plot canvas background override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub background: Option<Color>,
    /// Optional plot grid line override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub grid: Option<Color>,
    /// Optional plot axis and tick label override.
    #[serde(with = "crate::theme::serde_color::opt")]
    pub axis: Option<Color>,
    /// Ordered series color sequence; falls back to `accent`/`success`/`warning`/`error`/`text` when empty.
    #[serde(default)]
    #[serde(with = "crate::theme::serde_color::vec")]
    pub series: Vec<Color>,
}

/// Fully resolved plot colors ready for retained plot widgets.
#[derive(Debug, Clone)]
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

/// Core semantic UI palette from which widget visuals are derived.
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
    /// Primary foreground text color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub text: Color,
    /// Secondary, hint, and disabled text color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub text_muted: Color,
    /// Primary action and focus highlight color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub accent: Color,
    /// Hover state color for accented controls.
    #[serde(with = "crate::theme::serde_color::c")]
    pub accent_hover: Color,
    /// Dividers and control outlines.
    #[serde(with = "crate::theme::serde_color::c")]
    pub border: Color,
    /// Semantic error indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub error: Color,
    /// Semantic warning indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub warning: Color,
    /// Semantic success indicator color.
    #[serde(with = "crate::theme::serde_color::c")]
    pub success: Color,
}

/// Complete serializable theme definition authored in JSON, TOML, or XML.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "theme")]
pub struct ThemeDefinition {
    /// Theme identity, display label, and light/dark variant.
    pub meta: ThemeMeta,
    /// Core semantic UI colors.
    pub colors: ThemeColors,
    /// Optional plot-specific color overrides.
    #[serde(default)]
    pub plot: PlotColors,
}

/// Error returned when loading, parsing, or selecting a theme.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Filesystem I/O failure while reading a theme file or directory.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// JSON deserialization failure.
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// TOML deserialization failure.
    #[error("TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// XML deserialization failure.
    #[error("XML: {0}")]
    Xml(String),
    /// Theme file has an extension other than `.json`, `.toml`, or `.xml`.
    #[error("unsupported theme file format: {0}")]
    UnsupportedFormat(String),
    /// Malformed color string encountered during parsing.
    #[error("invalid colour: {0:?}")]
    BadColor(String),
    /// Requested theme name is not present in [`ThemeRegistry`].
    #[error("unknown theme: {0:?}")]
    UnknownTheme(String),
    /// Wrapper attaching the source file path to a parse error.
    #[error("{path}: {error}")]
    Load {
        /// Path of the theme file that failed to parse.
        path: PathBuf,
        /// Underlying parse error.
        error: Box<Self>,
    },
}

/// Supported on-disk theme file formats inferred from file extension.
#[derive(Debug, Clone, Copy)]
pub enum ThemeFormat {
    /// JSON format (`.json`).
    Json,
    /// TOML format (`.toml`).
    Toml,
    /// XML format (`.xml`).
    Xml,
}

/// Owns the [`ThemeRegistry`], active [`ThemeDefinition`], change version counter, and event queue.
///
/// # Examples
///
/// ```
/// use std::path::PathBuf;
/// use luracs_core::theme::{ThemeManager, names};
///
/// let mut mgr = ThemeManager::new(PathBuf::new(), PathBuf::new(), Some(names::DARK));
/// assert_eq!(mgr.current_name(), names::DARK);
/// assert_eq!(mgr.version(), 0);
///
/// mgr.set_theme_by_name(names::LIGHT).unwrap();
/// assert_eq!(mgr.current_name(), names::LIGHT);
/// assert_eq!(mgr.version(), 1);
/// assert_eq!(mgr.drain_events().len(), 1);
/// ```
pub struct ThemeManager {
    store: Store,
    registry: ThemeRegistry,
    craft_themes: HashMap<String, ThemeDef>,
    current: ThemeDefinition,
    active_craft: ThemeDef,
    appearance: Appearance,
    resolved: Resolved,
    version: u64,
    builtin_dir: PathBuf,
    user_dir: PathBuf,
    events: VecDeque<ThemeManagerEvent>,
}

impl fmt::Debug for ThemeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThemeManager")
            .field("current", &self.current.meta.name)
            .field("appearance", &self.appearance)
            .field("version", &self.version)
            .field("builtin_dir", &self.builtin_dir)
            .field("user_dir", &self.user_dir)
            .field("store_dir", &self.store.dir())
            .field("total_themes", &self.registry.len())
            .finish_non_exhaustive()
    }
}

/// Events emitted by [`ThemeManager`] when the active theme changes.
#[derive(Debug, Clone)]
pub enum ThemeManagerEvent {
    /// Emitted on every successful [`ThemeManager::set_theme_by_name`] or
    /// [`ThemeManager::refresh_current`] so callers can persist the selection.
    ThemeChanged {
        /// Canonical machine name of the newly active theme.
        name: String,
    },
}

/// Identifying metadata for a [`ThemeDefinition`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeMeta {
    /// Unique machine identifier across [`ThemeRegistry`].
    pub name: String,
    /// Optional human-friendly label shown in menus.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Whether this theme targets light or dark chrome.
    pub variant: Variant,
}

/// Ordered registry mapping theme names to [`ThemeDefinition`]s.
#[derive(Debug, Default)]
pub struct ThemeRegistry {
    themes: HashMap<String, ThemeDefinition>,
    order: Vec<String>,
}

/// Convenience result alias for theme operations.
pub type ThemeResult<T> = std::result::Result<T, ThemeError>;

/// Light or dark polarity of a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    /// Light background with dark foreground text.
    Light,
    /// Dark background with light foreground text.
    Dark,
}

/// Returns the built-in Catppuccin Frappé dark [`ThemeDefinition`].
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

/// Returns the built-in Catppuccin Latte light [`ThemeDefinition`].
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

/// Returns the built-in Catppuccin Macchiato dark [`ThemeDefinition`].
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

/// Returns the built-in Catppuccin Mocha dark [`ThemeDefinition`].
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

/// Returns the built-in neutral dark [`ThemeDefinition`].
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

/// Returns the built-in neutral light [`ThemeDefinition`].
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

/// Loads a [`ThemeDefinition`] from `path`, selecting the parser from the file extension.
///
/// # Errors
///
/// Returns [`ThemeError::UnsupportedFormat`] if the extension is not `.json`, `.toml`, or
/// `.xml`, [`ThemeError::Io`] if reading the file fails, or [`ThemeError::Load`] wrapping
/// the underlying format error if parsing fails.
pub fn load_theme_file(path: &Path) -> ThemeResult<ThemeDefinition> {
    let format = ThemeFormat::from_path(path)
        .ok_or_else(|| ThemeError::UnsupportedFormat(path.display().to_string()))?;
    let text = std::fs::read_to_string(path)?;
    format.parse(&text).map_err(|error| ThemeError::Load {
        path: path.to_path_buf(),
        error: Box::new(error),
    })
}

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

const fn default_appearance_for(variant: Variant) -> Appearance {
    Appearance {
        mode: match variant {
            Variant::Light => Mode::Light,
            Variant::Dark => Mode::Dark,
        },
        contrast: Contrast::Standard,
        size: Size::Comfortable,
        text_size: TextSize::Small,
        reduced_motion: false,
    }
}

fn sanitize_theme_id(name: &str) -> ThemeId {
    if let Ok(id) = ThemeId::parse(name) {
        return id;
    }
    let mut sanitized = String::with_capacity(name.len().min(64));
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '.' | '_' | '-')
        {
            sanitized.push(lower);
        } else {
            sanitized.push('-');
        }
        if sanitized.len() >= 64 {
            break;
        }
    }
    if sanitized.len() < 2
        || !sanitized
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        sanitized = format!("luracs-{sanitized}");
        sanitized.truncate(64);
    }
    ThemeId::parse(&sanitized)
        .or_else(|_| ThemeId::parse("luracs-custom"))
        .unwrap_or_else(|_| craft_theme::builtins()[0].id.clone())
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

impl ThemeDefinition {
    /// Builds a [`ThemeDefinition`] from a [`craft_theme::ThemeDef`] resolved at `appearance`.
    #[must_use]
    pub fn from_craft_theme(def: &ThemeDef, appearance: Appearance) -> Self {
        let resolved = craft_theme::resolve(def, appearance, None);
        let c = &resolved.tokens.color;
        let plot_resolved = ResolvedPlotColors::from_resolved(&resolved);
        Self {
            meta: ThemeMeta {
                name: def.id.as_str().to_string(),
                display_name: Some(def.name.clone()),
                variant: match resolved.variant_used {
                    Mode::Light => Variant::Light,
                    Mode::Dark => Variant::Dark,
                },
            },
            colors: ThemeColors {
                background: rgba_to_color(c.surface.panel),
                surface: rgba_to_color(c.surface.sunken),
                surface_raised: rgba_to_color(c.surface.raised),
                text: rgba_to_color(c.text.normal),
                text_muted: rgba_to_color(c.text.muted),
                accent: rgba_to_color(c.accent.solid),
                accent_hover: rgba_to_color(c.accent.hover),
                border: rgba_to_color(c.line.border),
                error: rgba_to_color(c.status.bad.fg),
                warning: rgba_to_color(c.status.warn.fg),
                success: rgba_to_color(c.status.good.fg),
            },
            plot: PlotColors {
                background: Some(plot_resolved.background),
                grid: Some(plot_resolved.grid),
                axis: Some(plot_resolved.axis),
                series: plot_resolved.series,
            },
        }
    }

    /// Synthesizes a [`craft_theme::ThemeDef`] from this [`ThemeDefinition`] by mapping its
    /// semantic palette onto Craft seeds and mode-specific color pins.
    #[must_use]
    pub fn to_craft_theme(&self) -> ThemeDef {
        let c = &self.colors;
        let pins = Pins::from_iter([
            (ColorToken::SurfaceBackground, color_to_rgba(c.background)),
            (ColorToken::SurfacePanel, color_to_rgba(c.background)),
            (ColorToken::SurfaceSunken, color_to_rgba(c.surface)),
            (ColorToken::SurfaceRaised, color_to_rgba(c.surface_raised)),
            (ColorToken::SurfaceControl, color_to_rgba(c.surface)),
            (ColorToken::TextNormal, color_to_rgba(c.text)),
            (ColorToken::TextMuted, color_to_rgba(c.text_muted)),
            (ColorToken::AccentSolid, color_to_rgba(c.accent)),
            (ColorToken::AccentHover, color_to_rgba(c.accent_hover)),
            (ColorToken::LineBorder, color_to_rgba(c.border)),
            (ColorToken::StatusBadFg, color_to_rgba(c.error)),
            (ColorToken::StatusBadSolid, color_to_rgba(c.error)),
            (ColorToken::StatusWarnFg, color_to_rgba(c.warning)),
            (ColorToken::StatusWarnSolid, color_to_rgba(c.warning)),
            (ColorToken::StatusGoodFg, color_to_rgba(c.success)),
            (ColorToken::StatusGoodSolid, color_to_rgba(c.success)),
            (ColorToken::StateHover, color_to_rgba(c.surface_raised)),
        ]);
        let (variants, mode_pins) = match self.meta.variant {
            Variant::Light => (
                Variants::LightOnly,
                ModePins {
                    light: pins,
                    dark: Pins::default(),
                },
            ),
            Variant::Dark => (
                Variants::DarkOnly,
                ModePins {
                    light: Pins::default(),
                    dark: pins,
                },
            ),
        };
        ThemeDef {
            id: sanitize_theme_id(&self.meta.name),
            name: self.meta.label().to_string(),
            version: 1,
            seeds: Seeds {
                neutral: color_to_rgba(c.background),
                accent: color_to_rgba(c.accent),
                status: Status {
                    good: color_to_rgba(c.success),
                    warn: color_to_rgba(c.warning),
                    bad: color_to_rgba(c.error),
                    info: color_to_rgba(c.accent),
                },
            },
            mode_seeds: ModeSeeds::default(),
            shape: None,
            variants,
            pins: mode_pins,
            high_contrast: ModePins::default(),
            contrast_intent: ContrastIntent::Standard,
            icon_pack: None,
            apps: BTreeMap::new(),
        }
    }

    /// Resolves the effective plot palette, filling omitted [`PlotColors`] fields from [`ThemeColors`].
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

fn craft_theme_map_from_builtins_and_store(
    registry: &mut ThemeRegistry,
    store: &mut Store,
) -> HashMap<String, ThemeDef> {
    let mut craft_themes = HashMap::new();
    for def in craft_theme::builtins() {
        craft_themes.insert(def.id.as_str().to_string(), def.clone());
    }
    let library = store.library();
    for problem in &library.problems {
        tracing::warn!("craft theme library: {problem}");
    }
    for entry in library.entries {
        let appearance = default_appearance_for(match entry.theme.variants {
            Variants::LightOnly => Variant::Light,
            Variants::Both | Variants::DarkOnly => Variant::Dark,
        });
        registry.register(ThemeDefinition::from_craft_theme(&entry.theme, appearance));
        craft_themes.insert(entry.id.as_str().to_string(), entry.theme);
    }
    for def in registry.iter() {
        craft_themes
            .entry(def.meta.name.clone())
            .or_insert_with(|| def.to_craft_theme());
    }
    craft_themes
}

fn is_craft_store_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == "selection.json"
        || name == "selection.lock"
        || (name.starts_with("selection.broken-") && name.ends_with(".json"))
}

impl ThemeManager {
    /// Returns the currently active [`craft_theme::ThemeDef`].
    #[must_use]
    pub const fn active_craft_theme(&self) -> &ThemeDef {
        &self.active_craft
    }

    /// Returns the currently active [`craft_theme::Appearance`].
    #[must_use]
    pub const fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// Returns the directory scanned for shipped theme overrides.
    pub fn builtin_dir(&self) -> &Path {
        &self.builtin_dir
    }

    /// Returns the compiled-in Craft themes from [`craft_theme::builtins`].
    #[must_use]
    pub fn craft_builtins() -> &'static [ThemeDef] {
        craft_theme::builtins()
    }

    /// Looks up a registered theme's [`craft_theme::ThemeDef`] by canonical name.
    #[must_use]
    pub fn craft_theme(&self, name: &str) -> Option<&ThemeDef> {
        self.craft_themes.get(name)
    }

    /// Returns the currently active [`ThemeDefinition`].
    pub const fn current(&self) -> &ThemeDefinition {
        &self.current
    }

    /// Returns the canonical machine name of the currently active theme.
    pub fn current_name(&self) -> &str {
        &self.current.meta.name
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
        Self::new(PathBuf::new(), PathBuf::new(), preferred)
    }

    /// Constructs a [`ThemeManager`], opening a [`craft_theme_store::Store`] at
    /// [`SuiteDir::at`] for `user_dir` (or [`SuiteDir::memory`] when `user_dir` is empty),
    /// registering `LuRaCs` and Craft built-ins, and scanning `builtin_dir` and `user_dir`.
    ///
    /// Resolves `preferred` to a registered theme, falling back to [`names::DEFAULT`]
    /// and then to the first available theme. The caller is responsible for applying
    /// [`Self::resolved`] or [`Self::current`] to the UI renderer after construction.
    pub fn new(
        builtin_dir: impl Into<PathBuf>,
        user_dir: impl Into<PathBuf>,
        preferred: Option<&str>,
    ) -> Self {
        let builtin_dir = builtin_dir.into();
        let user_dir = user_dir.into();

        let suite_dir = if user_dir.as_os_str().is_empty() {
            SuiteDir::memory()
        } else {
            SuiteDir::at(&user_dir)
        };
        let mut store = Store::open(
            &suite_dir,
            StoreOptions::new(concat!("luracs ", env!("CARGO_PKG_VERSION"))),
        );
        if let Err(problem) = store.load_selection() {
            tracing::warn!("craft theme store selection: {problem}");
        }

        let mut registry = ThemeRegistry::with_builtins();
        for err in registry.load_dir(&builtin_dir) {
            tracing::warn!("built-in theme: {err}");
        }
        for err in registry.load_dir(&user_dir) {
            tracing::warn!("user theme: {err}");
        }

        let craft_themes = craft_theme_map_from_builtins_and_store(&mut registry, &mut store);

        let current = preferred
            .and_then(|n| registry.get(n).cloned())
            .or_else(|| registry.get(names::DEFAULT).cloned())
            .or_else(|| registry.iter().next().cloned())
            .unwrap_or_else(catppuccin_mocha);

        let active_craft = craft_themes
            .get(&current.meta.name)
            .cloned()
            .unwrap_or_else(|| current.to_craft_theme());
        let appearance = default_appearance_for(current.meta.variant);
        let resolved = craft_theme::resolve(&active_craft, appearance, None);

        tracing::debug!(
            active = %current.meta.name,
            total_themes = registry.len(),
            store_dir = ?store.dir(),
            "Initialized theme manager"
        );

        Self {
            store,
            registry,
            craft_themes,
            current,
            active_craft,
            appearance,
            resolved,
            version: 0,
            builtin_dir,
            user_dir,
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
    /// existing active theme if its name is no longer present in the registry.
    pub fn refresh_current(&mut self) -> ThemeResult<()> {
        let name = self.current.meta.name.clone();
        let current = self
            .registry
            .get(&name)
            .cloned()
            .unwrap_or_else(|| self.current.clone());
        let active_craft = self
            .craft_themes
            .get(&current.meta.name)
            .cloned()
            .unwrap_or_else(|| current.to_craft_theme());
        self.resolved = craft_theme::resolve(&active_craft, self.appearance, None);
        self.active_craft = active_craft;
        self.current = current;
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.meta.name.clone(),
        });
        Ok(())
    }

    /// Returns a reference to the underlying [`ThemeRegistry`].
    pub const fn registry(&self) -> &ThemeRegistry {
        &self.registry
    }

    /// Rescans the Craft theme store library and both legacy theme directories while
    /// keeping built-ins registered, returning any per-file load errors without aborting.
    pub fn reload(&mut self) -> Vec<ThemeError> {
        if let Err(problem) = self.store.load_selection() {
            tracing::warn!("craft theme store selection: {problem}");
        }
        let mut registry = ThemeRegistry::with_builtins();
        let mut errors = registry.load_dir(&self.builtin_dir);
        errors.extend(registry.load_dir(&self.user_dir));
        let craft_themes = craft_theme_map_from_builtins_and_store(&mut registry, &mut self.store);
        self.registry = registry;
        self.craft_themes = craft_themes;
        errors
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
        craft_theme::resolve(&self.active_craft, appearance, None)
    }

    /// Resolves plot colors for the active theme from [`Self::resolved`], honoring any
    /// explicit [`PlotColors`] overrides declared on legacy [`ThemeDefinition`]s.
    #[must_use]
    pub fn resolved_plot_colors(&self) -> ResolvedPlotColors {
        let base = ResolvedPlotColors::from_resolved(&self.resolved);
        let p = &self.current.plot;
        ResolvedPlotColors {
            background: p.background.unwrap_or(base.background),
            grid: p.grid.unwrap_or(base.grid),
            axis: p.axis.unwrap_or(base.axis),
            series: if p.series.is_empty() {
                base.series
            } else {
                p.series.clone()
            },
        }
    }

    /// Updates the active [`craft_theme::Appearance`], re-resolves [`Self::resolved`],
    /// bumps [`Self::version`], and emits [`ThemeManagerEvent::ThemeChanged`].
    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.appearance = appearance;
        self.resolved = craft_theme::resolve(&self.active_craft, appearance, None);
        if self.active_craft.id.is_builtin() || self.store.theme(&self.active_craft.id).is_some() {
            self.current = ThemeDefinition::from_craft_theme(&self.active_craft, appearance);
        }
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.meta.name.clone(),
        });
    }

    /// Switches the active theme to `name`, persists Craft selection changes to the
    /// backing [`Store`] when applicable, bumps [`Self::version`], and emits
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
        let active_craft = self
            .craft_themes
            .get(&theme.meta.name)
            .cloned()
            .unwrap_or_else(|| theme.to_craft_theme());
        self.appearance.mode = match theme.meta.variant {
            Variant::Light => Mode::Light,
            Variant::Dark => Mode::Dark,
        };
        self.resolved = craft_theme::resolve(&active_craft, self.appearance, None);

        // Persist selection into `craft-theme-store` when picking a Craft built-in or library theme.
        if active_craft.id.is_builtin() || self.store.theme(&active_craft.id).is_some() {
            let base = self.store.accepted().clone();
            if let Err(err) = self
                .store
                .update(&base, SelectionChange::pick_theme(&active_craft))
            {
                tracing::debug!(theme = %active_craft.id, "craft theme store update skipped: {err}");
            }
        }

        self.active_craft = active_craft;
        self.current = theme;
        self.version = self.version.wrapping_add(1);
        self.emit(ThemeManagerEvent::ThemeChanged {
            name: self.current.meta.name.clone(),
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

    /// Returns the user theme directory scanned for custom theme files.
    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    /// Returns the monotonic counter bumped on every [`Self::set_theme_by_name`],
    /// [`Self::refresh_current`], or [`Self::set_appearance`], used by retained widgets
    /// to detect style invalidation.
    pub const fn version(&self) -> u64 {
        self.version
    }
}

impl ThemeMeta {
    /// Returns [`Self::display_name`] when set, or [`Self::name`] otherwise.
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

impl ThemeRegistry {
    /// Returns `true` if a theme with `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.themes.contains_key(name)
    }

    /// Returns a reference to the registered [`ThemeDefinition`] for `name`, if any.
    pub fn get(&self, name: &str) -> Option<&ThemeDefinition> {
        self.themes.get(name)
    }

    /// Returns `true` if no themes are registered.
    pub fn is_empty(&self) -> bool {
        self.themes.is_empty()
    }

    /// Iterates over registered themes in display order.
    pub fn iter(&self) -> impl Iterator<Item = &ThemeDefinition> {
        self.order.iter().filter_map(|n| self.themes.get(n))
    }

    /// Returns the number of registered themes.
    pub fn len(&self) -> usize {
        self.themes.len()
    }

    /// Scans `dir` for `.json`, `.toml`, and `.xml` files and registers all valid themes.
    ///
    /// Files managed by [`craft_theme_store`] (`selection.json`, `selection.lock`) are skipped.
    /// Per-file parse and I/O errors are collected and returned without aborting the scan.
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
            if !path.is_file() || is_craft_store_file(&path) {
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

    /// Iterates over registered theme names in display order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    /// Inserts or replaces a theme by [`ThemeMeta::name`], preserving its display position on replacement.
    pub fn register(&mut self, theme: ThemeDefinition) {
        let name = theme.meta.name.clone();
        if !self.themes.contains_key(&name) {
            self.order.push(name.clone());
        }
        self.themes.insert(name, theme);
    }

    /// Constructs a [`ThemeRegistry`] pre-populated with all compiled-in `LuRaCs` and
    /// [`craft_theme::builtins`] themes.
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
        for def in craft_theme::builtins() {
            let variant = match def.variants {
                Variants::LightOnly => Variant::Light,
                Variants::Both | Variants::DarkOnly => Variant::Dark,
            };
            r.register(ThemeDefinition::from_craft_theme(
                def,
                default_appearance_for(variant),
            ));
        }
        r
    }
}

/// Canonical identifiers for compiled-in themes.
pub mod names {
    /// Catppuccin Frappé dark theme identifier.
    pub const CATPPUCCIN_FRAPPE: &str = "catppuccin-frappe";
    /// Catppuccin Latte light theme identifier.
    pub const CATPPUCCIN_LATTE: &str = "catppuccin-latte";
    /// Catppuccin Macchiato dark theme identifier.
    pub const CATPPUCCIN_MACCHIATO: &str = "catppuccin-macchiato";
    /// Catppuccin Mocha dark theme identifier.
    pub const CATPPUCCIN_MOCHA: &str = "catppuccin-mocha";
    /// Craft default suite theme identifier (`"craft.artcraft"`).
    pub const CRAFT_ARTCRAFT: &str = craft_theme::SUITE_DEFAULT;
    /// Neutral dark theme identifier.
    pub const DARK: &str = "dark";
    /// Default theme identifier used when no user preference is configured.
    pub const DEFAULT: &str = CATPPUCCIN_MOCHA;

    /// Neutral light theme identifier.
    pub const LIGHT: &str = "light";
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
        let expected_builtin_count = 6 + craft_theme::builtins().len();
        let reg = ThemeRegistry::with_builtins();
        assert!(!reg.is_empty());
        assert_eq!(reg.len(), expected_builtin_count);
        assert!(reg.contains(&default_name));
        assert!(reg.contains(names::CRAFT_ARTCRAFT));
        assert!(reg.contains("craft.graphite"));
        assert_eq!(reg.iter().count(), expected_builtin_count);
        assert_eq!(reg.names().count(), expected_builtin_count);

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

        // ThemeManager lifecycle (backed by Craft Store at `dir`)
        let mut mgr = ThemeManager::new(&dir, &dir, Some("custom-json"));
        assert_eq!(mgr.current_name(), "custom-json");
        assert_eq!(mgr.version(), 0);
        assert_eq!(mgr.builtin_dir(), dir.as_path());
        assert_eq!(mgr.user_dir(), dir.as_path());
        assert_eq!(mgr.store().dir(), Some(dir.clone()));
        assert!(mgr.registry().contains("custom-json"));
        assert!(!mgr.resolved_plot_colors().series.is_empty());

        mgr.refresh_current().unwrap();
        assert_eq!(mgr.version(), 1);

        mgr.set_theme_by_name(&light_name).unwrap();
        assert!(matches!(
            mgr.set_theme_by_name("no-such-theme"),
            Err(ThemeError::UnknownTheme(_))
        ));

        assert_eq!(mgr.current().meta.name, light_name);
        assert_eq!(mgr.version(), 2);

        // Switching to a Craft built-in persists into `store` and resolves cleanly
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

        let reload_errs = mgr.reload();
        assert!(!reload_errs.is_empty()); // broken.{json,toml,xml} reported without aborting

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
        mgr.set_appearance(light_appearance);
        assert_eq!(mgr.resolved().variant_used, Mode::Light);
        assert_eq!(mgr.current().meta.variant, Variant::Light);
        assert_eq!(mgr.version(), 1);
    }
}
