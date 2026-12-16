#![allow(dead_code, reason = "settings API used by tests and staged UI")]

//! Application-wide settings and per-user file paths.
//!
//! Settings are organised into logical [`Category`] sections. Each category
//! is a self-contained struct that serialises to the correspondingly-named
//! key in `settings.json`, so the on-disk layout mirrors the UI directly.
//!
//! [`Paths`] and [`Temp`] are runtime-only and never serialised.
//!
//! [`Settings`] holds a `VecDeque<SettingsEvent>` the GUI drains each frame;
//! that replaces the Python Qt signals (`sigSettingChanged`,
//! `latestConnectionUpdated`).

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::command_registry::CommandRegistry;
use crate::keymap::{KeyChord, Keymap};
use crate::theme::ColorScheme;

static APP_DATA_ROOT_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

// ===========================================================================
// Category enum
// ===========================================================================

/// A logical group of settings. Every category is one section in the
/// settings UI and one key in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Theme,
    Plotting,
    Importing,
    Scanning,
    Gps,
    Optimizer,
    RealTime,
    Spectrogram,
    Logging,
    Connections,
    Session,
    Keybindings,
}

/// Bounded list of recently-used BLE connection names.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Connections {
    pub recent: VecDeque<String>,
}

/// GPS sampling and everything about how points appear and are recorded on
/// the map.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Gps {
    pub sample_frequency: f64,
    /// 0–255 alpha channel for plotted map points.
    pub point_alpha: u8,
    pub move_to_current_max_rate_s: f64,
    pub save_extra_gps_data: bool,
    pub save_extra_measurement_time_data: bool,
}

/// What happens automatically when a spectrum or instrument is imported.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Importing {
    pub load_rois: bool,
    pub load_instrument: bool,
    pub load_calibration: bool,
}

/// Logging verbosity and destinations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Logging {
    /// Emit verbose per-step messages during peak-fit calculations.
    pub verbose_calculations: bool,
    /// Maximum number of log lines kept in memory.
    pub buffer_length: usize,
    pub catch_exceptions: bool,
    pub write_to_file: bool,
    pub write_to_console: bool,
}

/// Peak-fit optimiser knobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Optimizer {
    pub max_iter: usize,
    pub tolerance: f64,
    pub use_chi2_weight: bool,
}

/// Overrides for [`Paths::with_overrides`]. Useful in tests and whenever a
/// machine-specific layout must be pinned down.
#[derive(Debug, Clone, Default)]
pub struct PathOverrides {
    pub base: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
    pub last_opened_dir: Option<PathBuf>,
}

// ===========================================================================
// Paths
// ===========================================================================

/// Per-user file locations. Rebuilt each launch; never serialised.
#[derive(Debug, Clone)]
pub struct Paths {
    pub base: PathBuf,
    pub appdata: PathBuf,
    pub config: PathBuf,
    pub resources: PathBuf,
    pub themes: PathBuf,
    pub nuclide_data: PathBuf,
    pub bibliography: PathBuf,
    pub documentation_dir: PathBuf,

    pub spectrum_library: PathBuf,
    pub spectrogram_library: PathBuf,
    pub roi_library: PathBuf,
    pub datalog_library: PathBuf,
    pub unique_instrument_library: PathBuf,
    pub generic_instrument_library: PathBuf,
    pub third_party_drivers_library: PathBuf,
    pub settings_file: PathBuf,
    pub persistence_file: PathBuf,

    pub last_opened_dir: PathBuf,
}

/// How spectrum and map plots are rendered.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Plotting {
    pub pen: bool,
    pub brush: bool,
    /// Upper bound on the spectrum plot energy axis (keV).
    pub energy_max: f64,
    /// Show spectra in tabs instead of the classic stacked view.
    pub tabbed_spectrum_view: bool,
}

/// Rolling buffer for the numeric "real-time values" readout.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RealTime {
    pub values_buffer_length: usize,
}

/// Acquisition loop timing and scan durations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Scanning {
    pub update_loop_delay_s: f64,
    pub spectrum_update_delay_s: f64,
    pub ui_scan_length: u32,
    pub headless_scan_length: u32,
}

/// Last-used values from the previous session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub last_map_url: String,
    pub last_deconv_response_file: String,
    pub last_network_ip: String,
    pub recent_files: Vec<PathBuf>,
}

// ===========================================================================
// Events
// ===========================================================================

/// A single setting was changed.
#[derive(Debug, Clone)]
pub struct SettingChanged {
    pub category: Category,
    pub field: String,
    pub value: Value,
}

// ===========================================================================
// Settings
// ===========================================================================

pub struct Settings {
    // Serialised categories (mirrors `SettingsFile`).
    pub theme: Theme,
    pub plotting: Plotting,
    pub importing: Importing,
    pub scanning: Scanning,
    pub gps: Gps,
    pub optimizer: Optimizer,
    pub real_time: RealTime,
    pub spectrogram: Spectrogram,
    pub logging: Logging,
    pub connections: Connections,
    pub session: Session,
    /// Sparse per-command keyboard shortcut overrides (`command_id -> canonical chord | ""`).
    pub keybindings: BTreeMap<String, String>,

    // Runtime-only.
    pub headless: bool,
    pub paths: Paths,
    pub temp: Temp,

    events: VecDeque<SettingsEvent>,
}

// ===========================================================================
// Builder
// ===========================================================================

/// Fluent constructor for [`Settings`].
#[derive(Debug, Default)]
pub struct SettingsBuilder {
    headless: Option<bool>,
    paths: Option<Paths>,
    temp: Option<Temp>,
    load_from_disk: bool,
}

// ===========================================================================
// Errors
// ===========================================================================

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cannot determine user home / data directory")]
    NoHomeDir,
    #[error("unknown settings category: {0}")]
    UnknownCategory(String),
    #[error("unknown field {field:?} in category {category:?}")]
    UnknownField { category: String, field: String },
    #[error("value type mismatch when updating {category}.{field}")]
    TypeMismatch { category: String, field: String },
    #[error("invalid value for {category}.{field}: {reason}")]
    InvalidValue {
        category: String,
        field: String,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    /// Equivalent to `sigSettingChanged.emit(group, variable, value)`.
    SettingChanged(SettingChanged),
    /// Equivalent to `latestConnectionUpdated.emit(list)`.
    LatestConnectionUpdated(Vec<String>),
}

// ===========================================================================
// SettingsFile (on-disk shape)
// ===========================================================================

/// The exact shape of `settings.json`. Mirrors [`Settings`] minus the
/// runtime-only fields (`headless`, `paths`, `temp`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsFile {
    pub theme: Theme,
    pub plotting: Plotting,
    pub importing: Importing,
    pub scanning: Scanning,
    pub gps: Gps,
    pub optimizer: Optimizer,
    pub real_time: RealTime,
    pub spectrogram: Spectrogram,
    pub logging: Logging,
    pub connections: Connections,
    pub session: Session,
    /// Sparse per-command keyboard shortcut overrides (`command_id -> canonical chord | ""`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keybindings: BTreeMap<String, String>,
}

pub type SettingsResult<T> = std::result::Result<T, SettingsError>;

// ===========================================================================
// Shared handle
// ===========================================================================

/// `Arc<RwLock<Settings>>` lets the GUI hold a read lock for rendering and
/// take a write lock only when a setting changes.
pub type SharedSettings = Arc<RwLock<Settings>>;

pub trait SharedSettingsExt {
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings>;
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings>;
}

/// Spectrogram history depth and ROI overlay duration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Spectrogram {
    /// Number of recent acquisition rows kept in the spectrogram history.
    pub history_length: usize,
    /// How long (seconds) ROIs stay overlaid on the spectrogram.
    pub roi_display_duration_s: f64,
}

// ===========================================================================
// Temp (runtime-only)
// ===========================================================================

#[derive(Debug, Clone, Default)]
pub struct Temp {
    pub spectrum_view_cursor: bool,
    pub spectrum_view_emission_lines_to_cursor: bool,
    pub spectrum_view_show_roi_labels: bool,
    pub is_si: bool,
}

// ===========================================================================
// Category structs
// ===========================================================================

/// Colour palette, font size, and the palette used to colour-rotate spectra.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// Currently-selected theme name (matches a file in `paths.themes`).
    pub name: String,
    /// Palette used by the auto colour-rotator.
    pub color_rotator_scheme: ColorScheme,
    pub font_size: u32,
    /// Optional Craft surface scheme (`"flat"` | `"quiet"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_scheme: Option<String>,
    /// Optional Craft brightness tone (`"dark"` | `"medium_dark"` | `"medium_light"` | `"light"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_brightness: Option<String>,
    /// Optional Craft UI density (`"compact"` | `"comfortable"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_density: Option<String>,
}

fn ensure_dir(p: PathBuf) -> SettingsResult<PathBuf> {
    fs::create_dir_all(&p)?;
    Ok(p)
}

fn home_dir() -> SettingsResult<PathBuf> {
    if let Some(root) = APP_DATA_ROOT_OVERRIDE.get() {
        return ensure_dir(root.clone());
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .ok_or(SettingsError::NoHomeDir)
}

/// Bundled-release exe directory (if `resources/` sits next to the exe),
/// otherwise the nearest ancestor of the crate root containing `resources/` (development).
fn runtime_base() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
        && parent.join("resources").exists()
    {
        return parent.to_path_buf();
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .ancestors()
        .find(|p| p.join("resources").is_dir())
        .unwrap_or(manifest_dir)
        .to_path_buf()
}

/// Override the single base application directory (used on Android where
/// `directories::ProjectDirs` cannot resolve `$HOME` / XDG paths).
pub fn set_app_data_root(path: PathBuf) {
    drop(APP_DATA_ROOT_OVERRIDE.set(path));
}

fn update_field<T>(
    target: &mut T,
    category: Category,
    field: &str,
    value: Value,
) -> SettingsResult<()>
where
    T: Serialize + serde::de::DeserializeOwned,
{
    let mut current = serde_json::to_value(&*target)?;
    let obj = current
        .as_object_mut()
        .ok_or_else(|| SettingsError::TypeMismatch {
            category: category.as_str().to_string(),
            field: field.to_string(),
        })?;
    if !obj.contains_key(field) && !category.contains_field(field) {
        return Err(SettingsError::UnknownField {
            category: category.as_str().to_string(),
            field: field.to_string(),
        });
    }
    obj.insert(field.to_string(), value);
    *target = serde_json::from_value(current).map_err(|_| SettingsError::TypeMismatch {
        category: category.as_str().to_string(),
        field: field.to_string(),
    })?;
    Ok(())
}

/// Resolve the single per-user base directory for config, libraries, and UI state.
///
/// - Linux: `$XDG_CONFIG_HOME/luracs` (default `~/.config/luracs`)
/// - macOS: `~/Library/Application Support/LuRaCs`
/// - Windows: `%APPDATA%\LuRaCs\config`
/// - Android / mobile override: `APP_DATA_ROOT_OVERRIDE`
// Creates real per-user directories under $HOME; not exercised by unit tests.
#[cfg_attr(coverage_nightly, coverage(off))]
fn user_base_dir() -> SettingsResult<PathBuf> {
    if let Some(root) = APP_DATA_ROOT_OVERRIDE.get() {
        return ensure_dir(root.clone());
    }
    let proj = ProjectDirs::from("", "", "LuRaCs").ok_or(SettingsError::NoHomeDir)?;
    ensure_dir(proj.config_dir().to_path_buf())
}

// ===========================================================================
// Generic field updater
// ===========================================================================

fn validate_setting_value(category: Category, field: &str, value: Value) -> SettingsResult<Value> {
    if category == Category::Theme {
        match field {
            "craft_scheme" => {
                return match value {
                    Value::Null => Ok(Value::Null),
                    Value::String(raw) => {
                        let norm = raw.trim().to_ascii_lowercase();
                        match norm.as_str() {
                            "" => Ok(Value::Null),
                            "flat" | "quiet" => Ok(Value::String(norm)),
                            _ => Err(SettingsError::InvalidValue {
                                category: category.as_str().to_string(),
                                field: field.to_string(),
                                reason: format!("expected \"flat\" or \"quiet\", got {raw:?}"),
                            }),
                        }
                    }
                    _ => Err(SettingsError::TypeMismatch {
                        category: category.as_str().to_string(),
                        field: field.to_string(),
                    }),
                };
            }
            "craft_brightness" => {
                return match value {
                    Value::Null => Ok(Value::Null),
                    Value::String(raw) => {
                        let norm = raw.trim().to_ascii_lowercase();
                        match norm.as_str() {
                            "" => Ok(Value::Null),
                            "dark" | "medium_dark" | "medium_light" | "light" => {
                                Ok(Value::String(norm))
                            }
                            _ => Err(SettingsError::InvalidValue {
                                category: category.as_str().to_string(),
                                field: field.to_string(),
                                reason: format!(
                                    "expected \"dark\", \"medium_dark\", \"medium_light\", or \"light\", got {raw:?}"
                                ),
                            }),
                        }
                    }
                    _ => Err(SettingsError::TypeMismatch {
                        category: category.as_str().to_string(),
                        field: field.to_string(),
                    }),
                };
            }
            "craft_density" => {
                return match value {
                    Value::Null => Ok(Value::Null),
                    Value::String(raw) => {
                        let norm = raw.trim().to_ascii_lowercase();
                        match norm.as_str() {
                            "" => Ok(Value::Null),
                            "compact" | "comfortable" => Ok(Value::String(norm)),
                            _ => Err(SettingsError::InvalidValue {
                                category: category.as_str().to_string(),
                                field: field.to_string(),
                                reason: format!(
                                    "expected \"compact\" or \"comfortable\", got {raw:?}"
                                ),
                            }),
                        }
                    }
                    _ => Err(SettingsError::TypeMismatch {
                        category: category.as_str().to_string(),
                        field: field.to_string(),
                    }),
                };
            }
            _ => {}
        }
    }
    Ok(value)
}

impl Category {
    /// Every category, in a sensible UI order.
    pub const ALL: &'static [Self] = &[
        Self::Theme,
        Self::Plotting,
        Self::Importing,
        Self::Scanning,
        Self::Gps,
        Self::Optimizer,
        Self::RealTime,
        Self::Spectrogram,
        Self::Logging,
        Self::Connections,
        Self::Session,
        Self::Keybindings,
    ];

    /// Machine-stable identifier — also the JSON key for this category.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Plotting => "plotting",
            Self::Importing => "importing",
            Self::Scanning => "scanning",
            Self::Gps => "gps",
            Self::Optimizer => "optimizer",
            Self::RealTime => "real_time",
            Self::Spectrogram => "spectrogram",
            Self::Logging => "logging",
            Self::Connections => "connections",
            Self::Session => "session",
            Self::Keybindings => "keybindings",
        }
    }

    /// Whether `field` belongs to this category.
    pub fn contains_field(self, field: &str) -> bool {
        self.fields().contains(&field)
    }

    /// Human-readable heading for a settings panel.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Plotting => "Plotting",
            Self::Importing => "Importing",
            Self::Scanning => "Scanning",
            Self::Gps => "GPS & map",
            Self::Optimizer => "Optimizer",
            Self::RealTime => "Real-time values",
            Self::Spectrogram => "Spectrogram",
            Self::Logging => "Logging",
            Self::Connections => "Recent connections",
            Self::Session => "Last session",
            Self::Keybindings => "Shortcuts",
        }
    }

    /// Every field name in this category, in declaration order.
    pub const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Theme => &[
                "name",
                "color_rotator_scheme",
                "font_size",
                "craft_scheme",
                "craft_brightness",
                "craft_density",
            ],
            Self::Plotting => &["pen", "brush", "energy_max", "tabbed_spectrum_view"],
            Self::Importing => &["load_rois", "load_instrument", "load_calibration"],
            Self::Scanning => &[
                "update_loop_delay_s",
                "spectrum_update_delay_s",
                "ui_scan_length",
                "headless_scan_length",
            ],
            Self::Gps => &[
                "sample_frequency",
                "point_alpha",
                "move_to_current_max_rate_s",
                "save_extra_gps_data",
                "save_extra_measurement_time_data",
            ],
            Self::Optimizer => &["max_iter", "tolerance", "use_chi2_weight"],
            Self::RealTime => &["values_buffer_length"],
            Self::Spectrogram => &["history_length", "roi_display_duration_s"],
            Self::Logging => &[
                "verbose_calculations",
                "buffer_length",
                "catch_exceptions",
                "write_to_file",
                "write_to_console",
            ],
            Self::Connections => &["recent"],
            Self::Session => &[
                "last_map_url",
                "last_deconv_response_file",
                "last_network_ip",
                "recent_files",
            ],
            Self::Keybindings => &["overrides"],
        }
    }

    /// Find the category that owns `field` (field names are globally unique).
    pub fn of_field(field: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.contains_field(field))
    }
}

impl FromStr for Category {
    type Err = SettingsError;

    fn from_str(s: &str) -> SettingsResult<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|c| c.as_str().eq_ignore_ascii_case(s))
            .ok_or_else(|| SettingsError::UnknownCategory(s.to_string()))
    }
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.display_name())
    }
}

impl Connections {
    /// Maximum number of remembered connections.
    pub const MAX_ITEMS: usize = 10;

    /// Append `name` if new, keeping the deque bounded to [`Self::MAX_ITEMS`].
    pub fn push(&mut self, name: impl Into<String>) {
        let name = name.into();
        if self.recent.iter().any(|c| c == &name) {
            return;
        }
        while self.recent.len() >= Self::MAX_ITEMS {
            self.recent.pop_front();
        }
        self.recent.push_back(name);
    }

    /// Enforce [`Self::MAX_ITEMS`] after loading from disk.
    pub fn trim(&mut self) {
        while self.recent.len() > Self::MAX_ITEMS {
            self.recent.pop_front();
        }
    }
}

impl Default for Gps {
    fn default() -> Self {
        Self {
            sample_frequency: 5.0,
            point_alpha: 255,
            move_to_current_max_rate_s: 1.0,
            save_extra_gps_data: false,
            save_extra_measurement_time_data: false,
        }
    }
}

impl Default for Importing {
    fn default() -> Self {
        Self {
            load_rois: true,
            load_instrument: true,
            load_calibration: true,
        }
    }
}

impl Default for Logging {
    fn default() -> Self {
        Self {
            verbose_calculations: true,
            buffer_length: 1024,
            catch_exceptions: true,
            write_to_file: false,
            write_to_console: false,
        }
    }
}

impl Default for Optimizer {
    fn default() -> Self {
        Self {
            max_iter: 250,
            tolerance: 1e-6,
            use_chi2_weight: true,
        }
    }
}

impl PathOverrides {
    pub fn appdata(mut self, p: impl Into<PathBuf>) -> Self {
        self.appdata = Some(p.into());
        self
    }
    pub fn base(mut self, p: impl Into<PathBuf>) -> Self {
        self.base = Some(p.into());
        self
    }
    pub fn config(mut self, p: impl Into<PathBuf>) -> Self {
        self.config = Some(p.into());
        self
    }
    pub fn last_opened_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.last_opened_dir = Some(p.into());
        self
    }

    pub fn new() -> Self {
        Self::default()
    }
}

impl Paths {
    /// Ensure all 7 library subdirectories exist under `self.appdata`.
    pub fn ensure_library_dirs(&self) -> SettingsResult<()> {
        for dir in [
            &self.spectrum_library,
            &self.spectrogram_library,
            &self.roi_library,
            &self.datalog_library,
            &self.unique_instrument_library,
            &self.generic_instrument_library,
            &self.third_party_drivers_library,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }
    fn from_base_and_appdata(base: PathBuf, config: PathBuf, appdata: PathBuf) -> Self {
        let resources = base.join("resources");
        let mut p = Self {
            resources: resources.clone(),
            themes: resources.join("themes"),
            nuclide_data: resources.join("nuclide_data"),
            bibliography: resources.join("docs").join("bibliography.md"),
            documentation_dir: resources.join("docs").join("documentation"),

            spectrum_library: PathBuf::new(),
            spectrogram_library: PathBuf::new(),
            roi_library: PathBuf::new(),
            datalog_library: PathBuf::new(),
            unique_instrument_library: PathBuf::new(),
            generic_instrument_library: PathBuf::new(),
            third_party_drivers_library: PathBuf::new(),
            settings_file: PathBuf::new(),
            persistence_file: PathBuf::new(),

            last_opened_dir: PathBuf::new(),
            base,
            config,
            appdata,
        };
        p.refresh_appdata_derived();
        p
    }

    pub fn new() -> SettingsResult<Self> {
        Self::with_overrides(PathOverrides::default())
    }
    fn refresh_appdata_derived(&mut self) {
        self.spectrum_library = self.appdata.join("spectrum_library");
        self.spectrogram_library = self.appdata.join("spectrogram_library");
        self.roi_library = self.appdata.join("roi_library");
        // BUG FIX vs Python: `datalog_library` was only set in `set_appdata`,
        // so the initial paths never had it.
        self.datalog_library = self.appdata.join("datalog_library");
        self.unique_instrument_library = self.appdata.join("unique_instrument_library");
        self.generic_instrument_library = self.appdata.join("generic_instrument_library");
        self.third_party_drivers_library = self.appdata.join("third_party_drivers_library");
        self.settings_file = self.config.join("settings.json");
        self.persistence_file = self.config.join("app.ron");
    }
    pub fn set_appdata(&mut self, path: impl Into<PathBuf>) {
        self.appdata = path.into();
        self.refresh_appdata_derived();
    }
    pub fn set_config(&mut self, path: impl Into<PathBuf>) {
        self.config = path.into();
        self.settings_file = self.config.join("settings.json");
        self.persistence_file = self.config.join("app.ron");
    }
    pub fn with_overrides(ov: PathOverrides) -> SettingsResult<Self> {
        let base = ov.base.unwrap_or_else(runtime_base);
        let config = match ov.config {
            Some(p) => ensure_dir(p)?,
            None => user_base_dir()?,
        };
        let appdata = match ov.appdata {
            Some(p) => ensure_dir(p)?,
            None => user_base_dir()?,
        };
        let mut paths = Self::from_base_and_appdata(base, config, appdata);
        paths.ensure_library_dirs()?;
        paths.last_opened_dir = match ov.last_opened_dir {
            Some(d) => d,
            None => {
                let tests_data = paths.base.join("tests").join("data");
                if tests_data.is_dir() {
                    tests_data
                } else if Path::new("tests/data").is_dir() {
                    PathBuf::from("tests/data")
                } else {
                    home_dir()?
                }
            }
        };
        Ok(paths)
    }
}

impl Default for Plotting {
    fn default() -> Self {
        Self {
            pen: true,
            brush: false,
            energy_max: 3000.0,
            tabbed_spectrum_view: false,
        }
    }
}

impl Default for RealTime {
    fn default() -> Self {
        Self {
            values_buffer_length: 60,
        }
    }
}

impl Default for Scanning {
    fn default() -> Self {
        Self {
            update_loop_delay_s: 1.0,
            spectrum_update_delay_s: 1.0,
            ui_scan_length: 5,
            headless_scan_length: 2,
        }
    }
}

impl Session {
    /// Prepend `path` to `recent_files`, deduplicating and capping at 10 entries.
    pub fn record_recent_file(&mut self, path: &Path) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(10);
    }
}

impl Settings {
    /// Register a new BLE connection name.
    pub fn add_new_connection(&mut self, wrapper_name: &str, connection_name: &str) {
        if connection_name != "BLE" {
            return;
        }
        self.connections.push(wrapper_name.to_string());
        self.emit_latest_connections();
    }
    pub fn builder() -> SettingsBuilder {
        SettingsBuilder::new()
    }
    /// Snapshot every field+value in a category as a JSON object.
    pub fn category_snapshot(&self, category: Category) -> Value {
        match category {
            Category::Theme => serde_json::to_value(&self.theme),
            Category::Plotting => serde_json::to_value(&self.plotting),
            Category::Importing => serde_json::to_value(&self.importing),
            Category::Scanning => serde_json::to_value(&self.scanning),
            Category::Gps => serde_json::to_value(&self.gps),
            Category::Optimizer => serde_json::to_value(&self.optimizer),
            Category::RealTime => serde_json::to_value(&self.real_time),
            Category::Spectrogram => serde_json::to_value(&self.spectrogram),
            Category::Logging => serde_json::to_value(&self.logging),
            Category::Connections => serde_json::to_value(&self.connections),
            Category::Session => serde_json::to_value(&self.session),
            Category::Keybindings => Ok(serde_json::json!({ "overrides": &self.keybindings })),
        }
        .unwrap_or(Value::Null)
    }
    pub fn drain_events(&mut self) -> Vec<SettingsEvent> {
        self.events.drain(..).collect()
    }
    pub fn drain_events_into(&mut self, out: &mut Vec<SettingsEvent>) {
        out.extend(self.events.drain(..));
    }
    fn emit(&mut self, event: SettingsEvent) {
        self.events.push_back(event);
    }
    fn emit_latest_connections(&mut self) {
        self.emit(SettingsEvent::LatestConnectionUpdated(
            self.connections.recent.iter().cloned().collect(),
        ));
    }
    /// Read a single field value.
    pub fn get_field(&self, category: Category, field: &str) -> Option<Value> {
        self.category_snapshot(category).get(field).cloned()
    }
    /// Load from `paths.settings_file`. Missing file is OK (first run).
    pub fn load(&mut self) -> SettingsResult<()> {
        let path = self.paths.settings_file.clone();
        self.load_from(path)
    }
    /// Load from an explicit file. Missing file is OK.
    pub fn load_from(&mut self, path: impl AsRef<Path>) -> SettingsResult<()> {
        let path = path.as_ref();
        if !path.exists() {
            tracing::debug!(path = %path.display(), "Settings file not found, using defaults");
            return Ok(());
        }
        let text = fs::read_to_string(path)?;
        self.load_from_str(&text)?;
        tracing::info!(path = %path.display(), "Loaded settings");
        Ok(())
    }
    /// Load from a JSON string.
    pub fn load_from_str(&mut self, text: &str) -> SettingsResult<()> {
        let file: SettingsFile = serde_json::from_str(text)?;
        self.theme = file.theme;
        self.plotting = file.plotting;
        self.importing = file.importing;
        self.scanning = file.scanning;
        self.gps = file.gps;
        self.optimizer = file.optimizer;
        self.real_time = file.real_time;
        self.spectrogram = file.spectrogram;
        self.logging = file.logging;
        self.connections = file.connections;
        self.session = file.session;
        self.keybindings = Keymap::from_overrides(&file.keybindings)
            .overrides()
            .clone();
        self.connections.trim();
        self.emit_latest_connections();
        Ok(())
    }

    /// Discover paths and build defaults.
    pub fn new() -> SettingsResult<Self> {
        Ok(Self::with_paths(Paths::new()?))
    }
    /// Write to `paths.settings_file`.
    pub fn save(&self) -> SettingsResult<()> {
        self.save_to(&self.paths.settings_file)
    }
    /// Write to an explicit file. Pretty-printed.
    pub fn save_to(&self, path: impl AsRef<Path>) -> SettingsResult<()> {
        let path = path.as_ref();
        let file = self.to_file();
        let text = serde_json::to_string_pretty(&file)?;
        fs::write(path, text)?;
        tracing::debug!(path = %path.display(), "Saved settings");
        Ok(())
    }
    /// Validate, normalize, and apply keyboard shortcut overrides.
    ///
    /// Rejects unknown [`CommandRegistry`] IDs or malformed non-empty [`KeyChord`] strings
    /// with [`SettingsError::InvalidValue`]. Valid updates normalize chords to canonical form,
    /// omit redundant defaults, update `self.keybindings`, and emit [`SettingsEvent::SettingChanged`].
    pub fn set_keybindings(&mut self, overrides: BTreeMap<String, String>) -> SettingsResult<()> {
        for (cmd_id, raw_chord) in &overrides {
            if CommandRegistry::find(cmd_id).is_none() {
                return Err(SettingsError::InvalidValue {
                    category: Category::Keybindings.as_str().to_string(),
                    field: cmd_id.clone(),
                    reason: format!("unknown command ID {cmd_id:?}"),
                });
            }
            let trimmed = raw_chord.trim();
            if !trimmed.is_empty() && KeyChord::parse(trimmed).is_none() {
                return Err(SettingsError::InvalidValue {
                    category: Category::Keybindings.as_str().to_string(),
                    field: cmd_id.clone(),
                    reason: format!("invalid shortcut chord {raw_chord:?}"),
                });
            }
        }
        let normalized = Keymap::from_overrides(&overrides).overrides().clone();
        let value = serde_json::to_value(&normalized)?;
        self.keybindings = normalized;
        self.emit(SettingsEvent::SettingChanged(SettingChanged {
            category: Category::Keybindings,
            field: "overrides".to_string(),
            value,
        }));
        Ok(())
    }
    /// Current on-disk representation.
    pub fn to_file(&self) -> SettingsFile {
        SettingsFile {
            theme: self.theme.clone(),
            plotting: self.plotting.clone(),
            importing: self.importing.clone(),
            scanning: self.scanning.clone(),
            gps: self.gps.clone(),
            optimizer: self.optimizer.clone(),
            real_time: self.real_time.clone(),
            spectrogram: self.spectrogram.clone(),
            logging: self.logging.clone(),
            connections: self.connections.clone(),
            session: self.session.clone(),
            keybindings: self.keybindings.clone(),
        }
    }
    /// Update a single field within a category.
    ///
    /// Type-checks the value via a JSON round-trip and emits a
    /// [`SettingChanged`] on success.
    pub fn update(&mut self, category: Category, field: &str, value: Value) -> SettingsResult<()> {
        let value = validate_setting_value(category, field, value)?;
        let update_value = value.clone();
        match category {
            Category::Theme => update_field(&mut self.theme, category, field, update_value)?,
            Category::Plotting => update_field(&mut self.plotting, category, field, update_value)?,
            Category::Importing => {
                update_field(&mut self.importing, category, field, update_value)?
            }
            Category::Scanning => update_field(&mut self.scanning, category, field, update_value)?,
            Category::Gps => update_field(&mut self.gps, category, field, update_value)?,
            Category::Optimizer => {
                update_field(&mut self.optimizer, category, field, update_value)?
            }
            Category::RealTime => update_field(&mut self.real_time, category, field, update_value)?,
            Category::Spectrogram => {
                update_field(&mut self.spectrogram, category, field, update_value)?
            }
            Category::Logging => update_field(&mut self.logging, category, field, update_value)?,
            Category::Connections => {
                update_field(&mut self.connections, category, field, update_value)?
            }
            Category::Session => update_field(&mut self.session, category, field, update_value)?,
            Category::Keybindings => {
                if field != "overrides" {
                    return Err(SettingsError::UnknownField {
                        category: category.as_str().to_string(),
                        field: field.to_string(),
                    });
                }
                let overrides: BTreeMap<String, String> = serde_json::from_value(update_value)
                    .map_err(|_| SettingsError::TypeMismatch {
                        category: category.as_str().to_string(),
                        field: field.to_string(),
                    })?;
                return self.set_keybindings(overrides);
            }
        }
        self.emit(SettingsEvent::SettingChanged(SettingChanged {
            category,
            field: field.to_string(),
            value,
        }));
        Ok(())
    }
    /// Build defaults around caller-supplied paths (tests, embedding).
    pub fn with_paths(paths: Paths) -> Self {
        Self {
            theme: Theme::default(),
            plotting: Plotting::default(),
            importing: Importing::default(),
            scanning: Scanning::default(),
            gps: Gps::default(),
            optimizer: Optimizer::default(),
            real_time: RealTime::default(),
            spectrogram: Spectrogram::default(),
            logging: Logging::default(),
            connections: Connections::default(),
            session: Session::default(),
            keybindings: BTreeMap::new(),

            headless: false,
            paths,
            temp: Temp::new(),

            events: VecDeque::new(),
        }
    }
}

impl SettingsBuilder {
    pub fn build(self) -> SettingsResult<Settings> {
        let paths = match self.paths {
            Some(p) => p,
            None => Paths::new()?,
        };
        let mut settings = Settings::with_paths(paths);
        if let Some(v) = self.headless {
            settings.headless = v;
        }
        if let Some(t) = self.temp {
            settings.temp = t;
        }
        if self.load_from_disk {
            settings.load()?;
        }
        Ok(settings)
    }
    pub const fn headless(mut self, v: bool) -> Self {
        self.headless = Some(v);
        self
    }
    /// Load from `paths.settings_file` after construction. Missing file OK.
    pub const fn load_from_disk(mut self, v: bool) -> Self {
        self.load_from_disk = v;
        self
    }

    pub fn new() -> Self {
        Self::default()
    }
    pub fn paths(mut self, v: Paths) -> Self {
        self.paths = Some(v);
        self
    }
    pub const fn temp(mut self, v: Temp) -> Self {
        self.temp = Some(v);
        self
    }
}

impl SettingsEvent {
    pub fn as_latest_connection_updated(&self) -> Option<&[String]> {
        match self {
            Self::LatestConnectionUpdated(v) => Some(v),
            _ => None,
        }
    }

    pub const fn as_setting_changed(&self) -> Option<&SettingChanged> {
        match self {
            Self::SettingChanged(c) => Some(c),
            _ => None,
        }
    }
}

impl SharedSettingsExt for SharedSettings {
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings> {
        self.read().expect("settings lock poisoned")
    }
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings> {
        self.write().expect("settings lock poisoned")
    }
}

impl Default for Spectrogram {
    fn default() -> Self {
        Self {
            history_length: 256,
            roi_display_duration_s: 60.0,
        }
    }
}

impl Temp {
    pub const fn new() -> Self {
        Self {
            spectrum_view_cursor: false,
            spectrum_view_emission_lines_to_cursor: true,
            spectrum_view_show_roi_labels: true,
            is_si: false,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            name: crate::theme::names::DEFAULT.into(),
            color_rotator_scheme: ColorScheme::Catppuccin,
            font_size: 10,
            craft_scheme: None,
            craft_brightness: None,
            craft_density: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paths_consolidated_single_base_and_library_dirs() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_paths_consolidated_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let root = dir.join("luracs_root");

        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(root.clone())
                .appdata(root.clone())
                .last_opened_dir(dir.clone()),
        )
        .unwrap();

        assert_eq!(paths.config, root);
        assert_eq!(paths.appdata, root);
        assert_eq!(paths.settings_file, root.join("settings.json"));
        assert_eq!(paths.persistence_file, root.join("app.ron"));
        for lib in [
            &paths.spectrum_library,
            &paths.spectrogram_library,
            &paths.roi_library,
            &paths.datalog_library,
            &paths.unique_instrument_library,
            &paths.generic_instrument_library,
            &paths.third_party_drivers_library,
        ] {
            assert_eq!(lib.parent(), Some(root.as_path()));
            assert!(
                lib.is_dir(),
                "expected library dir to be created: {}",
                lib.display()
            );
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_set_keybindings_validation_events_and_load_filtering() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_keybindings_settings_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let mut s = Settings::with_paths(paths);
        drop(s.drain_events());

        // Unknown command ID is rejected with InvalidValue and leaves keybindings untouched.
        let mut bad_cmd = BTreeMap::new();
        bad_cmd.insert("nonexistent.command".to_owned(), "Ctrl+Shift+X".to_owned());
        assert!(matches!(
            s.set_keybindings(bad_cmd),
            Err(SettingsError::InvalidValue { ref category, ref field, .. })
                if category == "keybindings" && field == "nonexistent.command"
        ));
        assert!(s.keybindings.is_empty());
        assert!(s.drain_events().is_empty());

        // Malformed chord string is rejected with InvalidValue.
        let mut bad_chord = BTreeMap::new();
        bad_chord.insert("file.import".to_owned(), "Ctrl+NotAKey".to_owned());
        assert!(matches!(
            s.set_keybindings(bad_chord),
            Err(SettingsError::InvalidValue { ref category, ref field, .. })
                if category == "keybindings" && field == "file.import"
        ));
        assert!(s.keybindings.is_empty());
        assert!(s.drain_events().is_empty());

        // Valid overrides (rebind, unbind, and redundant default) normalize and emit SettingChanged.
        let mut valid = BTreeMap::new();
        valid.insert("file.import".to_owned(), "ctrl+shift+i".to_owned());
        valid.insert("help.documentation.open".to_owned(), String::new());
        valid.insert("file.exit".to_owned(), "Ctrl+Q".to_owned()); // matches default -> omitted
        s.set_keybindings(valid).unwrap();

        assert_eq!(
            s.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );
        assert_eq!(
            s.keybindings
                .get("help.documentation.open")
                .map(String::as_str),
            Some("")
        );
        assert!(!s.keybindings.contains_key("file.exit"));

        let evs = s.drain_events();
        assert_eq!(evs.len(), 1);
        let changed = evs[0]
            .as_setting_changed()
            .expect("set_keybindings must emit SettingChanged");
        assert_eq!(changed.category, Category::Keybindings);
        assert_eq!(changed.field, "overrides");
        assert_eq!(
            changed.value.get("file.import").and_then(Value::as_str),
            Some("Ctrl+Shift+I")
        );

        // Category::Keybindings via Settings::update error & success paths.
        assert!(matches!(
            s.update(Category::Keybindings, "other", Value::Null),
            Err(SettingsError::UnknownField { ref category, ref field })
                if category == "keybindings" && field == "other"
        ));
        assert!(matches!(
            s.update(Category::Keybindings, "overrides", Value::Bool(true)),
            Err(SettingsError::TypeMismatch { ref category, ref field })
                if category == "keybindings" && field == "overrides"
        ));
        assert!(s.drain_events().is_empty());

        s.update(
            Category::Keybindings,
            "overrides",
            serde_json::json!({ "file.import": "Ctrl+Alt+I" }),
        )
        .unwrap();
        assert_eq!(
            s.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Alt+I")
        );
        let update_evs = s.drain_events();
        assert_eq!(update_evs.len(), 1);
        let update_changed = update_evs[0]
            .as_setting_changed()
            .expect("update(Category::Keybindings, \"overrides\", ...) must emit SettingChanged");
        assert_eq!(update_changed.category, Category::Keybindings);
        assert_eq!(update_changed.field, "overrides");
        assert_eq!(
            update_changed
                .value
                .get("file.import")
                .and_then(Value::as_str),
            Some("Ctrl+Alt+I")
        );

        // load_from_str safely filters unknown/malformed entries without failing load.
        let dirty_json = r#"{
            "keybindings": {
                "file.import": "ctrl+shift+o",
                "unknown.old.cmd": "Ctrl+9",
                "file.exit": "Ctrl+BogusKey"
            }
        }"#;
        s.load_from_str(dirty_json).unwrap();
        assert_eq!(s.keybindings.len(), 1);
        assert_eq!(
            s.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+O")
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_categories_paths_updates_and_persistence() {
        for cat in [
            Category::Theme,
            Category::Plotting,
            Category::Importing,
            Category::Scanning,
            Category::Gps,
            Category::Optimizer,
            Category::RealTime,
            Category::Spectrogram,
            Category::Logging,
            Category::Connections,
            Category::Session,
            Category::Keybindings,
        ] {
            assert!(!cat.as_str().is_empty());
            assert!(!cat.display_name().is_empty());
            assert!(!cat.fields().is_empty());
            let first = cat.fields()[0];
            assert!(cat.contains_field(first));
            assert_eq!(Category::of_field(first), Some(cat));
        }
        assert!(!Category::Theme.contains_field("nonexistent"));
        assert_eq!(Category::of_field("no_such_field_xyz"), None);

        let dir = std::env::temp_dir().join("luracs_test_settings");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();

        let mut s = Settings::builder()
            .headless(true)
            .paths(paths)
            .temp(Temp::new())
            .load_from_disk(false)
            .build()
            .unwrap();

        s.update(
            Category::Theme,
            "name",
            Value::String("light-catppuccin".into()),
        )
        .unwrap();
        s.update(Category::Optimizer, "use_chi2_weight", Value::Bool(true))
            .unwrap();
        s.update(Category::Importing, "load_calibration", Value::Bool(false))
            .unwrap();
        assert_eq!(
            s.get_field(Category::Theme, "name"),
            Some(Value::String("light-catppuccin".into()))
        );
        assert!(s.category_snapshot(Category::Theme).is_object());
        assert!(s.category_snapshot(Category::Optimizer).is_object());
        assert!(matches!(
            s.update(Category::Theme, "unknown", Value::Null),
            Err(SettingsError::UnknownField { .. })
        ));
        assert!(matches!(
            s.update(Category::Theme, "name", Value::Bool(true)),
            Err(SettingsError::TypeMismatch { .. })
        ));

        for i in 0..15 {
            s.add_new_connection("Mock", &format!("MOCK:{i}"));
        }
        s.save().unwrap();
        s.load().unwrap();

        let shared: SharedSettings = Arc::new(RwLock::new(s));
        assert!(shared.read_settings().headless);
        shared.write_settings().headless = false;

        let evs = shared.write_settings().drain_events();
        assert!(evs.iter().any(|e| e.as_setting_changed().is_some()));
        assert!(
            evs.iter()
                .any(|e| e.as_latest_connection_updated().is_some())
        );

        let mut extra = Vec::new();
        shared.write_settings().drain_events_into(&mut extra);
        assert!(extra.is_empty());

        shared
            .write_settings()
            .paths
            .set_config(dir.join("cfg2.json"));
        shared.write_settings().paths.set_appdata(dir.join("app2"));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_category_parsing_roundtrip_connections_and_builder() {
        // Display + FromStr (case-insensitive) for every category
        for cat in Category::ALL {
            assert_eq!(cat.to_string(), cat.display_name());
            assert_eq!(cat.as_str().parse::<Category>().unwrap(), *cat);
            assert_eq!(
                cat.as_str()
                    .to_ascii_uppercase()
                    .parse::<Category>()
                    .unwrap(),
                *cat
            );
        }
        assert!(matches!(
            "definitely_not_a_category".parse::<Category>(),
            Err(SettingsError::UnknownCategory(_))
        ));

        // Connections: dedupe, bounded push, trim
        let mut conns = Connections::default();
        for i in 0..(Connections::MAX_ITEMS + 3) {
            conns.push(format!("dev{i}"));
        }
        conns.push("dev5");
        assert_eq!(conns.recent.len(), Connections::MAX_ITEMS);
        assert_eq!(conns.recent.front().map(String::as_str), Some("dev3"));
        for i in 0..5 {
            conns.recent.push_back(format!("extra{i}"));
        }
        conns.trim();
        assert_eq!(conns.recent.len(), Connections::MAX_ITEMS);

        let dir = std::env::temp_dir().join("luracs_test_settings_roundtrip");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();

        // Builder with load_from_disk on a missing file is OK
        let mut s = Settings::builder()
            .paths(paths.clone())
            .load_from_disk(true)
            .build()
            .unwrap();
        assert!(!s.headless);

        // Every field in every category can be re-written with its own value
        for cat in Category::ALL {
            assert!(s.category_snapshot(*cat).is_object());
            for field in cat.fields() {
                if let Some(v) = s.get_field(*cat, field) {
                    s.update(*cat, field, v).unwrap();
                }
            }
        }
        let changed = s.drain_events();
        assert!(
            changed
                .iter()
                .all(|e| e.as_latest_connection_updated().is_none())
        );
        assert!(changed.iter().all(|e| e.as_setting_changed().is_some()));

        // add_new_connection only tracks BLE connections
        s.add_new_connection("RadiaCode-102", "USB");
        assert!(s.drain_events().is_empty());
        s.add_new_connection("RadiaCode-102", "BLE");
        s.add_new_connection("RaySID", "BLE");
        let evs = s.drain_events();
        assert_eq!(evs.len(), 2);
        assert_eq!(
            evs[1].as_latest_connection_updated().unwrap(),
            &["RadiaCode-102".to_string(), "RaySID".to_string()]
        );

        // Explicit save_to / load_from roundtrip, plus missing-file no-op
        let file = dir.join("explicit.json");
        s.save_to(&file).unwrap();
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load_from(dir.join("missing.json")).unwrap();
        assert!(reloaded.connections.recent.is_empty());
        reloaded.load_from(&file).unwrap();
        assert_eq!(reloaded.connections.recent.len(), 2);
        assert!(reloaded.load_from_str("not json").is_err());

        // Read-only environment helpers
        assert!(home_dir().unwrap().is_absolute());
        assert!(runtime_base().exists());

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_theme_craft_scheme_and_brightness_roundtrip_and_backwards_compat() {
        // Legacy settings.json without craft_scheme / craft_brightness deserializes cleanly.
        let legacy_json = r#"{
            "theme": {
                "name": "catppuccin-mocha",
                "color_rotator_scheme": "Catppuccin",
                "font_size": 12
            }
        }"#;
        let legacy: SettingsFile = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.theme.name, "catppuccin-mocha");
        assert_eq!(legacy.theme.font_size, 12);
        assert_eq!(legacy.theme.craft_scheme, None);
        assert_eq!(legacy.theme.craft_brightness, None);

        // When None, fields are omitted from serialized JSON.
        let serialized_default = serde_json::to_value(&legacy.theme).unwrap();
        assert!(serialized_default.get("craft_scheme").is_none());
        assert!(serialized_default.get("craft_brightness").is_none());

        // Round-trip when populated + Settings::update support on None fields.
        let dir =
            std::env::temp_dir().join(format!("luracs_test_craft_settings_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let mut s = Settings::with_paths(paths.clone());
        s.update(
            Category::Theme,
            "craft_scheme",
            Value::String("quiet".into()),
        )
        .unwrap();
        s.update(
            Category::Theme,
            "craft_brightness",
            Value::String("medium_dark".into()),
        )
        .unwrap();
        assert_eq!(s.theme.craft_scheme.as_deref(), Some("quiet"));
        assert_eq!(s.theme.craft_brightness.as_deref(), Some("medium_dark"));

        s.save().unwrap();
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load().unwrap();
        assert_eq!(reloaded.theme.craft_scheme.as_deref(), Some("quiet"));
        assert_eq!(
            reloaded.theme.craft_brightness.as_deref(),
            Some("medium_dark")
        );

        // Clearing back to None via update (Null or empty string) works too.
        reloaded
            .update(Category::Theme, "craft_brightness", Value::Null)
            .unwrap();
        assert_eq!(reloaded.theme.craft_brightness, None);
        reloaded
            .update(
                Category::Theme,
                "craft_scheme",
                Value::String(String::new()),
            )
            .unwrap();
        assert_eq!(reloaded.theme.craft_scheme, None);

        // Invalid values are rejected with SettingsError::InvalidValue.
        assert!(matches!(
            reloaded.update(
                Category::Theme,
                "craft_scheme",
                Value::String("neon".into()),
            ),
            Err(SettingsError::InvalidValue { .. })
        ));
        assert!(matches!(
            reloaded.update(
                Category::Theme,
                "craft_brightness",
                Value::String("ultra_dark".into()),
            ),
            Err(SettingsError::InvalidValue { .. })
        ));

        // craft_density validation, update, and round-trip
        assert_eq!(reloaded.theme.craft_density, None);
        reloaded
            .update(
                Category::Theme,
                "craft_density",
                Value::String("compact".into()),
            )
            .unwrap();
        assert_eq!(reloaded.theme.craft_density.as_deref(), Some("compact"));
        assert!(matches!(
            reloaded.update(
                Category::Theme,
                "craft_density",
                Value::String("spacious".into()),
            ),
            Err(SettingsError::InvalidValue { .. })
        ));

        // keybindings serde round-trip & omission when empty
        let empty_json = serde_json::to_value(reloaded.to_file()).unwrap();
        assert!(empty_json.get("keybindings").is_none());

        reloaded
            .keybindings
            .insert("file.import".into(), "Ctrl+Shift+I".into());
        reloaded
            .keybindings
            .insert("help.documentation.open".into(), String::new());
        reloaded.save().unwrap();

        let mut reloaded2 = Settings::with_paths(reloaded.paths.clone());
        reloaded2.load().unwrap();
        assert_eq!(reloaded2.theme.craft_density.as_deref(), Some("compact"));
        assert_eq!(
            reloaded2.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );
        assert_eq!(
            reloaded2
                .keybindings
                .get("help.documentation.open")
                .map(String::as_str),
            Some("")
        );

        // Legacy settings.json files containing an unknown `"workspace"` key must still load cleanly.
        let legacy_json =
            r#"{"theme":{"font_size":15},"workspace":{"loaded_spectra":["a"],"roi_regions":[]}}"#;
        reloaded2.load_from_str(legacy_json).unwrap();
        assert_eq!(reloaded2.theme.font_size, 15);

        drop(std::fs::remove_dir_all(&dir));
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(16))]
            #[test]
            fn prop_settings_font_size_json_round_trip(font_size in 8_u32..32_u32) {
                let dir = std::env::temp_dir().join(format!("luracs_settings_prop_{}_{font_size}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let paths = Paths::with_overrides(
                    PathOverrides::new()
                        .base(dir.clone())
                        .config(dir.join("cfg"))
                        .appdata(dir.join("app"))
                        .last_opened_dir(dir.clone()),
                )
                .unwrap();
                let mut s = Settings::with_paths(paths.clone());
                s.theme.font_size = font_size;
                let file = dir.join("settings.json");
                s.save_to(&file).unwrap();
                let raw = std::fs::read_to_string(&file).unwrap();
                let mut s2 = Settings::with_paths(paths);
                s2.load_from_str(&raw).unwrap();
                prop_assert_eq!(s2.theme.font_size, font_size);
                drop(std::fs::remove_dir_all(&dir));
            }
        }
    }
}
