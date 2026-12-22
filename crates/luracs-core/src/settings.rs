//! Application-wide settings, per-user directory layout, and `config.toml` persistence
//! via [`craft_settings::SettingsStore`].
//!
//! Persisted preferences are grouped into [`Category`] structs matching the
//! top-level tables of `config.toml`, while [`Paths`] and [`Temp`] hold
//! runtime-only state. Mutations enqueue [`SettingsEvent`]s drained by
//! [`crate::EventDispatcher`].

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use craft_settings::{LoadReport, Location, Settings as CraftSettings, SettingsStore, Source};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::command_registry::CommandRegistry;
use crate::keymap::{KeyChord, Keymap};
use crate::theme::ColorScheme;

static APP_DATA_ROOT_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Logical group of settings corresponding to one UI section and one `config.toml` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Bounded list of recently used BLE connection names.
    Connections,
    /// GPS polling frequency, map marker alpha, and extra metadata flags.
    Gps,
    /// Automatic import behavior for ROIs, instruments, and calibrations.
    Importing,
    /// Sparse per-command keyboard shortcut overrides.
    Keybindings,
    /// Logging verbosity, ring-buffer size, and output destinations.
    Logging,
    /// Peak-fitting optimizer iteration, tolerance, and weighting knobs.
    Optimizer,
    /// Spectrum and map plot rendering preferences.
    Plotting,
    /// Real-time numeric readout history buffer depth.
    RealTime,
    /// Live acquisition polling delays and device scan durations.
    Scanning,
    /// Last-used URLs, paths, IP addresses, and recent files.
    Session,
    /// Spectrogram rolling history length and ROI overlay duration.
    Spectrogram,
    /// Theme name, plot color scheme, font size, and Craft appearance overrides.
    Theme,
}

/// Bounded list of recently used BLE connection names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connections {
    /// Most recent BLE connection wrapper names, bounded to [`Self::MAX_ITEMS`].
    pub recent: VecDeque<String>,
}

/// GPS sampling and map point rendering/recording preferences.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gps {
    /// Minimum interval in seconds between automatic map recenter updates.
    pub move_to_current_max_rate_s: f64,
    /// Opacity (`0..=255`) for plotted map track points.
    pub point_alpha: u8,
    /// GPS polling frequency in Hz.
    pub sample_frequency: f64,
    /// Whether spectrogram rows store auxiliary GPS fields (`alt`, `course`, `speed`, `hdop`, `vdop`).
    pub save_extra_gps_data: bool,
    /// Whether spectrogram rows store `live_time` and `real_time` metadata.
    pub save_extra_measurement_time_data: bool,
}

/// Automatic actions taken when importing a spectrum file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Importing {
    /// Whether to apply energy calibration coefficients embedded in an imported spectrum.
    pub load_calibration: bool,
    /// Whether to register/associate the instrument metadata from an imported spectrum.
    pub load_instrument: bool,
    /// Whether to load ROIs bundled with an imported spectrum.
    pub load_rois: bool,
}

/// Logging verbosity, in-memory buffer capacity, and output targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Logging {
    /// Maximum number of log lines retained in memory.
    pub buffer_length: usize,
    /// Log uncaught panics via `tracing::error!` in the global panic hook.
    pub catch_exceptions: bool,
    /// Output destinations (`write_to_file` and `write_to_console`), flattened in `config.toml`.
    #[serde(flatten)]
    pub sinks: LoggingSinks,
    /// Emit verbose per-step messages during peak-fit calculations.
    pub verbose_calculations: bool,
}

/// Output destinations for [`Logging`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingSinks {
    /// Emit formatted log lines to standard output.
    pub write_to_console: bool,
    /// Append log lines to `luracs.log` in the system temporary directory.
    pub write_to_file: bool,
}

/// Peak-fitting optimizer convergence and weighting parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Optimizer {
    /// Evaluate finite-bin-width 5-point Gauss–Legendre averages (Baker & Cousins 1984)
    /// instead of bin-center point values during ROI peak fitting.
    pub integrate_bins: bool,
    /// Maximum number of Levenberg-Marquardt / nonlinear optimizer iterations.
    pub max_iter: usize,
    /// Relative convergence tolerance for stopping the optimizer.
    pub tolerance: f64,
    /// Whether to weight residuals by Poisson variance (chi-squared weighting).
    pub use_chi2_weight: bool,
}

/// Optional directory overrides for [`Paths::with_overrides`].
#[derive(Debug, Clone, Default)]
pub struct PathOverrides {
    /// Override for the data directory containing the seven library subdirectories.
    pub appdata: Option<PathBuf>,
    /// Override for the application installation/resource root directory.
    pub base: Option<PathBuf>,
    /// Override for the configuration directory containing `config.toml` and `app.ron`.
    pub config: Option<PathBuf>,
    /// Override for the initial file-dialog directory.
    pub last_opened_dir: Option<PathBuf>,
}

/// Resolved runtime filesystem locations for resources, config, and data libraries.
#[derive(Debug, Clone)]
pub struct Paths {
    /// Root directory under which all seven data libraries are stored.
    pub appdata: PathBuf,
    /// Application installation or workspace root containing `resources/`.
    pub base: PathBuf,
    /// Path to the bundled bibliography markdown file.
    pub bibliography: PathBuf,
    /// Per-user configuration directory containing `config.toml` and `app.ron`.
    pub config: PathBuf,
    /// Directory storing exported datalog files (`<appdata>/datalog_library`).
    pub datalog_library: PathBuf,
    /// Path to the bundled HTML/markdown documentation directory.
    pub documentation_dir: PathBuf,
    /// Directory storing generic instrument template JSON files (`<appdata>/generic_instrument_library`).
    pub generic_instrument_library: PathBuf,
    /// Most recently opened directory used to seed file dialogs.
    pub last_opened_dir: PathBuf,
    /// Bundled nuclear data directory (`<resources>/nuclide_data`).
    pub nuclide_data: PathBuf,
    /// Full path to the GUI layout persistence `app.ron` file.
    pub persistence_file: PathBuf,
    /// Bundled static resources directory (`<base>/resources`).
    pub resources: PathBuf,
    /// Directory storing saved ROI JSON files (`<appdata>/roi_library`).
    pub roi_library: PathBuf,
    /// Full path to the persisted `config.toml` file.
    pub settings_file: PathBuf,
    /// Directory storing SQLite spectrogram databases (`<appdata>/spectrogram_library`).
    pub spectrogram_library: PathBuf,
    /// Directory storing saved spectrum files (`<appdata>/spectrum_library`).
    pub spectrum_library: PathBuf,
    /// Bundled theme directory (`<resources>/themes`).
    pub themes: PathBuf,
    /// Directory storing third-party detector driver definitions (`<appdata>/third_party_drivers_library`).
    pub third_party_drivers_library: PathBuf,
    /// Directory storing per-serial unique instrument JSON files (`<appdata>/unique_instrument_library`).
    pub unique_instrument_library: PathBuf,
}

/// Spectrum and map plot rendering preferences.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plotting {
    /// Fill the area under plotted spectrum curves.
    pub brush: bool,
    /// Upper bound on the spectrum plot energy axis in `keV`.
    pub energy_max: f64,
    /// Draw spectrum outline strokes.
    pub pen: bool,
    /// Show spectra in individual tabs instead of a combined overlay view.
    pub tabbed_spectrum_view: bool,
}

/// Rolling buffer configuration for the real-time numeric readout panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RealTime {
    /// Maximum number of recent real-time rate samples retained in memory.
    pub values_buffer_length: usize,
}

/// Acquisition polling delays and Bluetooth/USB discovery scan durations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scanning {
    /// Device discovery scan duration in seconds when running headless.
    pub headless_scan_length: u32,
    /// Optional directory containing ORTEC `digiBase.rbf` / `digiBaseRH.rbf` FPGA bitstreams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ortec_rbf_dir: Option<String>,
    /// Delay in seconds between full spectrum readout ticks.
    pub spectrum_update_delay_s: f64,
    /// Device discovery scan duration in seconds when running with a UI.
    pub ui_scan_length: u32,
    /// Delay in seconds between real-time status/count-rate polling ticks.
    pub update_loop_delay_s: f64,
}

/// Last-used session values persisted across launches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Last detector response matrix file used in spectrum deconvolution.
    pub last_deconv_response_file: String,
    /// Last custom map tile server URL entered by the user.
    pub last_map_url: String,
    /// Last network detector IP/host address entered by the user.
    pub last_network_ip: String,
    /// Up to 10 most recently opened spectrum or spectrogram file paths (newest first).
    pub recent_files: Vec<PathBuf>,
}

/// Payload describing a single mutated setting field.
#[derive(Debug, Clone)]
pub struct SettingChanged {
    /// Category owning the changed field.
    pub category: Category,
    /// Field name within `category`.
    pub field: String,
    /// New serialized JSON value of the field.
    pub value: Value,
}

/// Complete runtime application settings combining persisted categories with [`Paths`] and [`Temp`].
///
/// # Examples
///
/// ```
/// use luracs_core::{Category, PathOverrides, Paths, Settings};
/// use serde_json::json;
///
/// let dir = std::env::temp_dir().join(format!("luracs_doc_settings_{}", std::process::id()));
/// let paths = Paths::with_overrides(
///     PathOverrides::new()
///         .base(dir.clone())
///         .config(dir.join("cfg"))
///         .appdata(dir.join("app"))
///         .last_opened_dir(dir.clone()),
/// )?;
/// let mut settings = Settings::with_paths(paths);
/// settings.update(Category::Plotting, "energy_max", json!(2500.0))?;
/// assert!((settings.plotting.energy_max - 2500.0).abs() < f64::EPSILON);
/// # let _ = std::fs::remove_dir_all(&dir);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Settings {
    /// Recently used BLE connection names.
    pub connections: Connections,
    events: VecDeque<SettingsEvent>,
    /// GPS sampling and map display settings.
    pub gps: Gps,
    /// Whether the application is running in headless CLI mode.
    pub headless: bool,
    /// Automatic import behavior settings.
    pub importing: Importing,
    in_memory: bool,
    /// Sparse per-command keyboard shortcut overrides (`command_id -> canonical chord | ""`).
    pub keybindings: BTreeMap<String, String>,
    /// Logging verbosity and output destination settings.
    pub logging: Logging,
    /// Peak-fitting optimizer parameters.
    pub optimizer: Optimizer,
    /// Resolved runtime filesystem paths (never serialized).
    pub paths: Paths,
    /// Spectrum and map plot rendering settings.
    pub plotting: Plotting,
    /// Real-time readout buffer settings.
    pub real_time: RealTime,
    /// Polling and scan timing settings.
    pub scanning: Scanning,
    /// Last-used session values and recent files.
    pub session: Session,
    /// Spectrogram history and ROI overlay settings.
    pub spectrogram: Spectrogram,
    store: Mutex<Option<SettingsStore<SettingsFile>>>,
    /// Ephemeral UI toggle flags (never serialized).
    pub temp: Temp,
    /// Theme, palette, font size, and Craft appearance settings.
    pub theme: Theme,
}

/// Fluent builder for constructing a [`Settings`] instance.
#[derive(Debug, Default)]
pub struct SettingsBuilder {
    headless: Option<bool>,
    in_memory: bool,
    load_from_disk: bool,
    paths: Option<Paths>,
    temp: Option<Temp>,
}

/// Error returned when discovering paths, loading/saving, or updating [`Settings`].
#[derive(Debug, Error)]
pub enum SettingsError {
    /// Value had the expected JSON type but failed domain validation.
    #[error("invalid value for {category}.{field}: {reason}")]
    InvalidValue {
        /// Category identifier.
        category: String,
        /// Target field name.
        field: String,
        /// Human-readable validation failure description.
        reason: String,
    },
    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// JSON serialization or deserialization failure (dynamic field updates).
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Could not resolve the per-user home or configuration directory.
    #[error("cannot determine user home / data directory")]
    NoHomeDir,
    /// Persistent settings store error from `craft-settings`.
    #[error("settings store error: {0}")]
    Store(#[from] craft_settings::SettingsError),
    /// TOML deserialization failure when parsing a `config.toml` document.
    #[error("TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    /// JSON value had the wrong type for the target setting field.
    #[error("value type mismatch when updating {category}.{field}")]
    TypeMismatch {
        /// Category identifier.
        category: String,
        /// Target field name.
        field: String,
    },
    /// Category string did not match any [`Category`] variant.
    #[error("unknown settings category: {0}")]
    UnknownCategory(String),
    /// Field name does not exist in the target [`Category`].
    #[error("unknown field {field:?} in category {category:?}")]
    UnknownField {
        /// Category identifier.
        category: String,
        /// Unrecognized field name.
        field: String,
    },
}

/// Events emitted by [`Settings`] when fields or recent connections change.
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    /// Emitted when the recent BLE connections list is updated or loaded.
    LatestConnectionUpdated(Vec<String>),
    /// Emitted after a successful [`Settings::update`] or [`Settings::set_keybindings`].
    SettingChanged(SettingChanged),
}

/// On-disk TOML schema of `config.toml`, mirroring [`Settings`] without runtime-only fields.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsFile {
    /// Persisted recent BLE connections.
    pub connections: Connections,
    /// Persisted GPS settings.
    pub gps: Gps,
    /// Persisted importing settings.
    pub importing: Importing,
    /// Sparse per-command keyboard shortcut overrides (`command_id -> canonical chord | ""`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keybindings: BTreeMap<String, String>,
    /// Persisted logging settings.
    pub logging: Logging,
    /// Persisted optimizer settings.
    pub optimizer: Optimizer,
    /// Persisted plotting settings.
    pub plotting: Plotting,
    /// Persisted real-time readout settings.
    pub real_time: RealTime,
    /// Persisted scanning settings.
    pub scanning: Scanning,
    /// Persisted last-session values.
    pub session: Session,
    /// Persisted spectrogram settings.
    pub spectrogram: Spectrogram,
    /// Persisted theme settings.
    pub theme: Theme,
}

/// Convenience result alias for [`Settings`] operations.
pub type SettingsResult<T> = Result<T, SettingsError>;

/// Thread-safe shared handle to [`Settings`] allowing concurrent readers and exclusive writers.
pub type SharedSettings = Arc<RwLock<Settings>>;

/// Convenience lock-acquisition helpers for [`SharedSettings`].
pub trait SharedSettingsExt {
    /// Acquires a shared read guard on the underlying [`Settings`].
    ///
    /// # Panics
    ///
    /// Panics if the `RwLock` is poisoned.
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings>;

    /// Acquires an exclusive write guard on the underlying [`Settings`].
    ///
    /// Callers must drop any [`Self::read_settings`] guard held on the same thread before
    /// calling this method to avoid self-deadlock.
    ///
    /// # Panics
    ///
    /// Panics if the `RwLock` is poisoned.
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings>;
}

/// Spectrogram history depth and ROI overlay duration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spectrogram {
    /// Number of recent acquisition rows kept in the spectrogram history.
    pub history_length: usize,
    /// Duration in seconds that ROIs remain overlaid on the spectrogram.
    pub roi_display_duration_s: f64,
}

/// Ephemeral runtime-only UI flags that are never serialized to `config.toml`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Temp {
    /// Auxiliary ephemeral UI flags (`is_si`, `spectrum_view_cursor`).
    pub extra: TempExtra,
    /// Whether nuclide emission lines near the cursor are displayed.
    pub spectrum_view_emission_lines_to_cursor: bool,
    /// Whether ROI labels are drawn on the spectrum plot.
    pub spectrum_view_show_roi_labels: bool,
    /// Whether the per-channel Poisson uncertainty band is drawn on the spectrum plot.
    pub spectrum_view_show_uncertainty_band: bool,
}

/// Auxiliary ephemeral UI flags dereferenced from [`Temp`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TempExtra {
    /// Whether locked SI Mode is currently active.
    pub is_si: bool,
    /// Whether the spectrum cursor crosshair is active.
    pub spectrum_view_cursor: bool,
}

/// Theme selection, font size, spectrum color rotator scheme, and Craft appearance overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// Palette used by the spectrum auto color-rotator.
    pub color_rotator_scheme: ColorScheme,
    /// Optional Craft brightness tone (`"dark"` | `"medium_dark"` | `"medium_light"` | `"light"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_brightness: Option<String>,
    /// Optional Craft UI density (`"compact"` | `"comfortable"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_density: Option<String>,
    /// Optional Craft surface scheme (`"flat"` | `"quiet"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_scheme: Option<String>,
    /// Optional UI font choice (`"inter"` | `"system"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_ui_font: Option<String>,
    /// Base UI font size in points.
    pub font_size: u32,
    /// Currently selected theme identifier.
    pub name: String,
}

impl CraftSettings for SettingsFile {
    const APP_ID: &'static str = "luracs";
    const SCHEMA_VERSION: u32 = 1;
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
    #[must_use]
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
    #[must_use]
    pub fn contains_field(self, field: &str) -> bool {
        self.fields().contains(&field)
    }

    /// Human-readable heading for a settings panel.
    #[must_use]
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
    #[must_use]
    pub const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Theme => &[
                "name",
                "color_rotator_scheme",
                "font_size",
                "craft_scheme",
                "craft_brightness",
                "craft_density",
                "craft_ui_font",
            ],
            Self::Plotting => &["pen", "brush", "energy_max", "tabbed_spectrum_view"],
            Self::Importing => &["load_rois", "load_instrument", "load_calibration"],
            Self::Scanning => &[
                "update_loop_delay_s",
                "spectrum_update_delay_s",
                "ui_scan_length",
                "headless_scan_length",
                "ortec_rbf_dir",
            ],
            Self::Gps => &[
                "sample_frequency",
                "point_alpha",
                "move_to_current_max_rate_s",
                "save_extra_gps_data",
                "save_extra_measurement_time_data",
            ],
            Self::Optimizer => &["max_iter", "tolerance", "use_chi2_weight", "integrate_bins"],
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
    #[must_use]
    pub fn of_field(field: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|cat| cat.contains_field(field))
    }
}

impl FromStr for Category {
    type Err = SettingsError;

    fn from_str(s: &str) -> SettingsResult<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|cat| cat.as_str().eq_ignore_ascii_case(s))
            .ok_or_else(|| SettingsError::UnknownCategory(s.to_owned()))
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
    pub fn push<S: Into<String>>(&mut self, name: S) {
        let name = name.into();
        if self.recent.iter().any(|item| item == &name) {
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
            move_to_current_max_rate_s: 1.0,
            point_alpha: 255,
            sample_frequency: 5.0,
            save_extra_gps_data: false,
            save_extra_measurement_time_data: false,
        }
    }
}

impl Default for Importing {
    fn default() -> Self {
        Self {
            load_calibration: true,
            load_instrument: true,
            load_rois: true,
        }
    }
}

impl Default for Logging {
    fn default() -> Self {
        Self {
            buffer_length: 1024,
            catch_exceptions: true,
            sinks: LoggingSinks::default(),
            verbose_calculations: true,
        }
    }
}

impl std::ops::Deref for Logging {
    type Target = LoggingSinks;

    fn deref(&self) -> &Self::Target {
        &self.sinks
    }
}

impl std::ops::DerefMut for Logging {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.sinks
    }
}

impl Default for Optimizer {
    fn default() -> Self {
        Self {
            integrate_bins: false,
            max_iter: 250,
            tolerance: 1e-6,
            use_chi2_weight: true,
        }
    }
}

impl PathOverrides {
    /// Sets the `appdata` directory override.
    #[must_use]
    pub fn appdata<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.appdata = Some(path.into());
        self
    }
    /// Sets the application `base` directory override.
    #[must_use]
    pub fn base<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.base = Some(path.into());
        self
    }
    /// Sets the `config` directory override.
    #[must_use]
    pub fn config<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.config = Some(path.into());
        self
    }
    /// Sets the initial `last_opened_dir` override.
    #[must_use]
    pub fn last_opened_dir<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.last_opened_dir = Some(path.into());
        self
    }

    /// Creates an empty [`PathOverrides`] with no directories pinned.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Paths {
    /// Creates all seven library subdirectories under `self.appdata` if missing.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] if creating any subdirectory fails.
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
        let mut paths = Self {
            appdata,
            base,
            bibliography: resources.join("docs").join("bibliography.md"),
            config,
            datalog_library: PathBuf::new(),
            documentation_dir: resources.join("docs").join("documentation"),
            generic_instrument_library: PathBuf::new(),
            last_opened_dir: PathBuf::new(),
            nuclide_data: resources.join("nuclide_data"),
            persistence_file: PathBuf::new(),
            resources: resources.clone(),
            roi_library: PathBuf::new(),
            settings_file: PathBuf::new(),
            spectrogram_library: PathBuf::new(),
            spectrum_library: PathBuf::new(),
            themes: resources.join("themes"),
            third_party_drivers_library: PathBuf::new(),
            unique_instrument_library: PathBuf::new(),
        };
        paths.refresh_appdata_derived();
        paths
    }

    /// Discovers platform-default directories and ensures all library directories exist.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoHomeDir`] if the user directory cannot be resolved, or
    /// [`SettingsError::Io`] if creating required directories fails.
    pub fn new() -> SettingsResult<Self> {
        Self::with_overrides(PathOverrides::default())
    }
    fn refresh_appdata_derived(&mut self) {
        self.spectrum_library = self.appdata.join("spectrum_library");
        self.spectrogram_library = self.appdata.join("spectrogram_library");
        self.roi_library = self.appdata.join("roi_library");
        self.datalog_library = self.appdata.join("datalog_library");
        self.unique_instrument_library = self.appdata.join("unique_instrument_library");
        self.generic_instrument_library = self.appdata.join("generic_instrument_library");
        self.third_party_drivers_library = self.appdata.join("third_party_drivers_library");
        self.settings_file = self.config.join(craft_settings::store::CONFIG_FILE);
        self.persistence_file = self.config.join("app.ron");
    }
    /// Updates `self.appdata` and recomputes all derived library paths.
    pub fn set_appdata<P: Into<PathBuf>>(&mut self, path: P) {
        self.appdata = path.into();
        self.refresh_appdata_derived();
    }
    /// Updates `self.config` and recomputes `settings_file` and `persistence_file`.
    pub fn set_config<P: Into<PathBuf>>(&mut self, path: P) {
        self.config = path.into();
        self.settings_file = self.config.join(craft_settings::store::CONFIG_FILE);
        self.persistence_file = self.config.join("app.ron");
    }
    /// Resolves paths using `ov` where provided, falling back to platform defaults.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoHomeDir`] if fallback directory resolution fails, or
    /// [`SettingsError::Io`] if creating any directory fails.
    pub fn with_overrides(ov: PathOverrides) -> SettingsResult<Self> {
        let base = ov.base.unwrap_or_else(runtime_base);
        let config = match ov.config {
            Some(path) => ensure_dir(path)?,
            None => user_base_dir()?,
        };
        let appdata = match ov.appdata {
            Some(path) => ensure_dir(path)?,
            None => user_base_dir()?,
        };
        let mut paths = Self::from_base_and_appdata(base, config, appdata);
        paths.ensure_library_dirs()?;
        paths.last_opened_dir = if let Some(dir) = ov.last_opened_dir {
            dir
        } else {
            let tests_data = paths.base.join("tests").join("data");
            if tests_data.is_dir() {
                tests_data
            } else if Path::new("tests/data").is_dir() {
                PathBuf::from("tests/data")
            } else {
                home_dir()?
            }
        };
        Ok(paths)
    }
}

impl Default for Plotting {
    fn default() -> Self {
        Self {
            brush: false,
            energy_max: 3000.0,
            pen: true,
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
            headless_scan_length: 2,
            ortec_rbf_dir: None,
            spectrum_update_delay_s: 1.0,
            ui_scan_length: 5,
            update_loop_delay_s: 1.0,
        }
    }
}

impl Session {
    /// Prepend `path` to `recent_files`, deduplicating and capping at 10 entries.
    pub fn record_recent_file(&mut self, path: &Path) {
        self.recent_files.retain(|existing| existing != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(10);
    }
}

impl Settings {
    /// Registers a BLE connection wrapper name and emits [`SettingsEvent::LatestConnectionUpdated`].
    pub fn add_new_connection(&mut self, wrapper_name: &str, connection_name: &str) {
        if connection_name != "BLE" {
            return;
        }
        self.connections.push(wrapper_name.to_owned());
        self.emit_latest_connections();
    }
    fn apply_file(&mut self, file: SettingsFile) {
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
    }
    /// Returns a new [`SettingsBuilder`] for fluent construction.
    #[must_use]
    pub fn builder() -> SettingsBuilder {
        SettingsBuilder::new()
    }
    /// Serializes all fields of `category` into a [`serde_json::Value`] object.
    pub fn category_snapshot(&self, category: Category) -> Value {
        match category {
            Category::Theme => serde_json::to_value(&self.theme),
            Category::Plotting => serde_json::to_value(self.plotting),
            Category::Importing => serde_json::to_value(self.importing),
            Category::Scanning => serde_json::to_value(&self.scanning),
            Category::Gps => serde_json::to_value(self.gps),
            Category::Optimizer => serde_json::to_value(self.optimizer),
            Category::RealTime => serde_json::to_value(self.real_time),
            Category::Spectrogram => serde_json::to_value(self.spectrogram),
            Category::Logging => serde_json::to_value(self.logging),
            Category::Connections => serde_json::to_value(&self.connections),
            Category::Session => serde_json::to_value(&self.session),
            Category::Keybindings => Ok(serde_json::json!({ "overrides": &self.keybindings })),
        }
        .unwrap_or(Value::Null)
    }
    /// Drains and returns all pending [`SettingsEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SettingsEvent> {
        self.events.drain(..).collect()
    }
    /// Appends all pending [`SettingsEvent`]s into `out` in FIFO order.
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
    /// Returns the serialized JSON value of `field` within `category`, if present.
    pub fn get_field(&self, category: Category, field: &str) -> Option<Value> {
        self.category_snapshot(category).get(field).cloned()
    }
    /// Loads settings from `self.paths.config/config.toml` via [`craft_settings::SettingsStore`],
    /// keeping defaults if the file does not exist and moving aside any damaged file.
    ///
    /// # Errors
    ///
    /// Never fails on missing or damaged TOML files (those fall back to defaults and are
    /// logged); returns `Err` only if an unexpected error occurs.
    pub fn load(&mut self) -> SettingsResult<()> {
        let (store, report) = self.open_store();
        log_load_report(&report);
        let loaded = if report.source == Source::Defaults {
            None
        } else {
            Some(store.get().clone())
        };
        *self.store.lock().unwrap_or_else(PoisonError::into_inner) = Some(store);
        if let Some(file) = loaded {
            self.apply_file(file);
        }
        Ok(())
    }
    /// Loads TOML settings from `path`, keeping defaults if the file does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] or [`SettingsError::Toml`] if an existing file cannot be
    /// read or parsed.
    pub fn load_from<P: AsRef<Path>>(&mut self, path: P) -> SettingsResult<()> {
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
    /// Parses settings from a TOML string, normalizing keybindings and recent connections.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Toml`] if `text` is not valid [`SettingsFile`] TOML.
    pub fn load_from_str(&mut self, text: &str) -> SettingsResult<()> {
        let file: SettingsFile = toml::from_str(text)?;
        self.apply_file(file);
        Ok(())
    }

    /// Discovers platform paths and constructs [`Settings`] with default values.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoHomeDir`] or [`SettingsError::Io`] if path discovery fails.
    pub fn new() -> SettingsResult<Self> {
        Ok(Self::with_paths(Paths::new()?))
    }
    fn open_store(&self) -> (SettingsStore<SettingsFile>, LoadReport) {
        let location = if self.in_memory {
            Location::Memory
        } else {
            Location::Dir(self.paths.config.clone())
        };
        SettingsStore::<SettingsFile>::open(location)
    }
    /// Persists the current settings atomically to `self.paths.config/config.toml` via
    /// [`craft_settings::SettingsStore`].
    ///
    /// No-op when constructed with [`Settings::with_in_memory`] /
    /// [`SettingsBuilder::in_memory`].
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Store`] if serialization, backup, or atomic writing fails.
    pub fn save(&self) -> SettingsResult<()> {
        let snapshot = self.to_file();
        let mut guard = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        let needs_reopen = guard.as_ref().is_none_or(|store| {
            !self.in_memory && store.dir() != Some(self.paths.config.as_path())
        });
        if needs_reopen {
            let (store, report) = self.open_store();
            if report.has_problems() {
                log_load_report(&report);
            }
            *guard = Some(store);
        }
        let result = guard.as_mut().map_or(Ok(()), |store| {
            store.update(|val| *val = snapshot);
            let flushed = store.flush();
            if flushed.is_ok()
                && let Some(path) = store.path()
            {
                tracing::debug!(path = %path.display(), "Saved settings");
            }
            flushed
        });
        drop(guard);
        result?;
        Ok(())
    }
    /// Persists the current settings as a schema-versioned TOML document to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Store`] or [`SettingsError::Io`] if serialization or writing fails.
    pub fn save_to<P: AsRef<Path>>(&self, path: P) -> SettingsResult<()> {
        let path = path.as_ref();
        let file = self.to_file();
        let mut doc = craft_settings::document::new_document(SettingsFile::SCHEMA_VERSION);
        craft_settings::document::merge_into(&mut doc, &file)
            .map_err(|err| craft_settings::SettingsError::Serialize(err.to_string()))?;
        let text = craft_settings::document::render(&doc);
        fs::write(path, text)?;
        tracing::debug!(path = %path.display(), "Saved settings");
        Ok(())
    }
    /// Validates, normalizes, and applies keyboard shortcut overrides.
    ///
    /// Valid updates normalize chords to canonical form, omit redundant defaults,
    /// update `self.keybindings`, and emit [`SettingsEvent::SettingChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::InvalidValue`] if any command ID is unknown to
    /// [`CommandRegistry`] or any non-empty shortcut fails [`KeyChord::parse`], or
    /// [`SettingsError::Json`] if serializing the event payload fails.
    pub fn set_keybindings(&mut self, overrides: BTreeMap<String, String>) -> SettingsResult<()> {
        let mut keymap = Keymap::new();
        for (cmd_id, raw_chord) in overrides {
            if CommandRegistry::find(&cmd_id).is_none() {
                return Err(SettingsError::InvalidValue {
                    category: Category::Keybindings.as_str().to_owned(),
                    field: cmd_id.clone(),
                    reason: format!("unknown command ID {cmd_id:?}"),
                });
            }
            let trimmed = raw_chord.trim();
            if trimmed.is_empty() {
                keymap.set_override(&cmd_id, None);
            } else if let Some(chord) = KeyChord::parse(trimmed) {
                keymap.set_override(&cmd_id, Some(chord));
            } else {
                return Err(SettingsError::InvalidValue {
                    category: Category::Keybindings.as_str().to_owned(),
                    field: cmd_id,
                    reason: format!("invalid shortcut chord {raw_chord:?}"),
                });
            }
        }
        let normalized = keymap.overrides().clone();
        let value = serde_json::to_value(&normalized)?;
        self.keybindings = normalized;
        self.emit(SettingsEvent::SettingChanged(SettingChanged {
            category: Category::Keybindings,
            field: "overrides".to_owned(),
            value,
        }));
        Ok(())
    }
    /// Advances the underlying [`craft_settings::SettingsStore`] debounce/retry timer if
    /// persistence is active, syncing any pending edits.
    pub fn tick_persistence(&self) -> Option<craft_settings::TickResult> {
        let snapshot = self.to_file();
        let mut guard = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        let tick = guard.as_mut().and_then(|store| {
            if !store.is_persistent() {
                return None;
            }
            store.update(|val| *val = snapshot);
            Some(store.tick(std::time::Instant::now()))
        });
        drop(guard);
        tick
    }
    /// Returns a cloned [`SettingsFile`] snapshot suitable for serialization.
    pub fn to_file(&self) -> SettingsFile {
        SettingsFile {
            connections: self.connections.clone(),
            gps: self.gps,
            importing: self.importing,
            keybindings: self.keybindings.clone(),
            logging: self.logging,
            optimizer: self.optimizer,
            plotting: self.plotting,
            real_time: self.real_time,
            scanning: self.scanning.clone(),
            session: self.session.clone(),
            spectrogram: self.spectrogram,
            theme: self.theme.clone(),
        }
    }
    /// Updates a single field within `category` and emits [`SettingsEvent::SettingChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::UnknownField`] if `field` does not belong to `category`,
    /// [`SettingsError::TypeMismatch`] if `value` cannot deserialize into the field's type,
    /// or [`SettingsError::InvalidValue`] if domain validation (e.g. Craft theme or
    /// keybinding constraints) rejects `value`.
    pub fn update(&mut self, category: Category, field: &str, value: Value) -> SettingsResult<()> {
        let value = validate_setting_value(category, field, value)?;
        let update_value = value.clone();
        match category {
            Category::Theme => update_field(&mut self.theme, category, field, update_value)?,
            Category::Plotting => update_field(&mut self.plotting, category, field, update_value)?,
            Category::Importing => {
                update_field(&mut self.importing, category, field, update_value)?;
            }
            Category::Scanning => update_field(&mut self.scanning, category, field, update_value)?,
            Category::Gps => update_field(&mut self.gps, category, field, update_value)?,
            Category::Optimizer => {
                update_field(&mut self.optimizer, category, field, update_value)?;
            }
            Category::RealTime => update_field(&mut self.real_time, category, field, update_value)?,
            Category::Spectrogram => {
                update_field(&mut self.spectrogram, category, field, update_value)?;
            }
            Category::Logging => update_field(&mut self.logging, category, field, update_value)?,
            Category::Connections => {
                update_field(&mut self.connections, category, field, update_value)?;
            }
            Category::Session => update_field(&mut self.session, category, field, update_value)?,
            Category::Keybindings => {
                if field != "overrides" {
                    return Err(SettingsError::UnknownField {
                        category: category.as_str().to_owned(),
                        field: field.to_owned(),
                    });
                }
                let Ok(overrides) =
                    serde_json::from_value::<BTreeMap<String, String>>(update_value)
                else {
                    return Err(SettingsError::TypeMismatch {
                        category: category.as_str().to_owned(),
                        field: field.to_owned(),
                    });
                };
                return self.set_keybindings(overrides);
            }
        }
        self.emit(SettingsEvent::SettingChanged(SettingChanged {
            category,
            field: field.to_owned(),
            value,
        }));
        Ok(())
    }
    /// Constructs default [`Settings`] backed by an in-memory [`craft_settings::Location::Memory`]
    /// store that never reads from or writes to disk (useful for tests and ephemeral sessions).
    #[must_use]
    pub fn with_in_memory(paths: Paths) -> Self {
        let mut settings = Self::with_paths(paths);
        settings.in_memory = true;
        settings
    }
    /// Constructs default [`Settings`] around caller-supplied `paths`.
    #[must_use]
    pub fn with_paths(paths: Paths) -> Self {
        Self {
            connections: Connections::default(),
            events: VecDeque::new(),
            gps: Gps::default(),
            headless: false,
            importing: Importing::default(),
            in_memory: false,
            keybindings: BTreeMap::new(),
            logging: Logging::default(),
            optimizer: Optimizer::default(),
            paths,
            plotting: Plotting::default(),
            real_time: RealTime::default(),
            scanning: Scanning::default(),
            session: Session::default(),
            spectrogram: Spectrogram::default(),
            store: Mutex::new(None),
            temp: Temp::new(),
            theme: Theme::default(),
        }
    }
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("headless", &self.headless)
            .field("in_memory", &self.in_memory)
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl SettingsBuilder {
    /// Builds [`Settings`], optionally loading `config.toml` from disk.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] if path discovery fails or if `load_from_disk` is enabled
    /// and loading fails.
    pub fn build(self) -> SettingsResult<Settings> {
        let paths = match self.paths {
            Some(explicit) => explicit,
            None => Paths::new()?,
        };
        let mut settings = if self.in_memory {
            Settings::with_in_memory(paths)
        } else {
            Settings::with_paths(paths)
        };
        if let Some(headless) = self.headless {
            settings.headless = headless;
        }
        if let Some(temp) = self.temp {
            settings.temp = temp;
        }
        if self.load_from_disk {
            settings.load()?;
        }
        Ok(settings)
    }
    /// Sets whether the constructed [`Settings`] runs in headless mode.
    #[must_use]
    pub const fn headless(mut self, enabled: bool) -> Self {
        self.headless = Some(enabled);
        self
    }
    /// Configures whether the underlying store uses [`craft_settings::Location::Memory`].
    #[must_use]
    pub const fn in_memory(mut self, enabled: bool) -> Self {
        self.in_memory = enabled;
        self
    }
    /// Configures whether [`Self::build`] loads `paths.settings_file` from disk.
    #[must_use]
    pub const fn load_from_disk(mut self, enabled: bool) -> Self {
        self.load_from_disk = enabled;
        self
    }

    /// Creates a default [`SettingsBuilder`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Supplies explicit [`Paths`] instead of discovering platform defaults.
    #[must_use]
    pub fn paths(mut self, paths: Paths) -> Self {
        self.paths = Some(paths);
        self
    }
    /// Supplies initial runtime-only [`Temp`] flags.
    #[must_use]
    pub const fn temp(mut self, temp: Temp) -> Self {
        self.temp = Some(temp);
        self
    }
}

impl SettingsEvent {
    /// Returns the recent connection list if this event is [`Self::LatestConnectionUpdated`].
    #[must_use]
    pub fn as_latest_connection_updated(&self) -> Option<&[String]> {
        match self {
            Self::LatestConnectionUpdated(list) => Some(list),
            Self::SettingChanged(_) => None,
        }
    }

    /// Returns the change payload if this event is [`Self::SettingChanged`].
    #[must_use]
    pub const fn as_setting_changed(&self) -> Option<&SettingChanged> {
        match self {
            Self::SettingChanged(changed) => Some(changed),
            Self::LatestConnectionUpdated(_) => None,
        }
    }
}

impl SharedSettingsExt for SharedSettings {
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings> {
        self.write().unwrap_or_else(PoisonError::into_inner)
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
    /// Constructs [`Temp`] with default interactive UI flags.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            extra: TempExtra {
                is_si: false,
                spectrum_view_cursor: false,
            },
            spectrum_view_emission_lines_to_cursor: true,
            spectrum_view_show_roi_labels: true,
            spectrum_view_show_uncertainty_band: false,
        }
    }
}

impl std::ops::Deref for Temp {
    type Target = TempExtra;

    fn deref(&self) -> &Self::Target {
        &self.extra
    }
}

impl std::ops::DerefMut for Temp {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.extra
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            color_rotator_scheme: ColorScheme::Catppuccin,
            craft_brightness: None,
            craft_density: None,
            craft_scheme: None,
            craft_ui_font: None,
            font_size: 10,
            name: crate::theme::names::DEFAULT.into(),
        }
    }
}

fn ensure_dir(path: PathBuf) -> SettingsResult<PathBuf> {
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn home_dir() -> SettingsResult<PathBuf> {
    if let Some(root) = APP_DATA_ROOT_OVERRIDE.get() {
        return ensure_dir(root.clone());
    }
    craft_platform::home::home_dir()
        .or_else(|| {
            directories::BaseDirs::new().map(|base_dirs| base_dirs.home_dir().to_path_buf())
        })
        .ok_or(SettingsError::NoHomeDir)
}

fn log_load_damage_and_errors(report: &LoadReport) {
    if let Some(damaged) = &report.damaged {
        tracing::warn!(
            path = %damaged.display(),
            moved_to = ?report.broken_moved_to,
            "Damaged config.toml moved aside; using defaults"
        );
    }
    for err in &report.section_errors {
        tracing::warn!(
            section = %err.section,
            error = %err.message,
            "Settings section reset to defaults"
        );
    }
}

fn log_load_location_warnings(report: &LoadReport) {
    if let Some(warning) = &report.warning {
        tracing::warn!(warning = %warning, "Settings location warning");
    }
    if let Some(reason) = &report.read_only {
        tracing::warn!(reason = %reason, "Settings store opened read-only");
    }
}

fn log_load_migration(report: &LoadReport) {
    if let Some(from) = report.migrated_from {
        tracing::info!(
            from,
            to = SettingsFile::SCHEMA_VERSION,
            "Migrated settings schema"
        );
    }
}

fn log_load_report(report: &LoadReport) {
    log_load_location_warnings(report);
    log_load_damage_and_errors(report);
    log_load_migration(report);
    log_load_source(report);
}

fn log_load_source(report: &LoadReport) {
    match (&report.source, &report.dir) {
        (source @ (Source::File | Source::Defaults), Some(dir)) => {
            log_load_source_with_dir(source, dir);
        }
        (source, _) => log_load_source_without_dir(source),
    }
}

fn log_load_source_with_dir(source: &Source, dir: &Path) {
    let path = dir.join(craft_settings::store::CONFIG_FILE);
    match source {
        Source::File => tracing::info!(path = %path.display(), "Loaded settings"),
        Source::Defaults => {
            tracing::debug!(path = %path.display(), "Settings file not found, using defaults");
        }
        Source::Legacy(_) => {}
    }
}

fn log_load_source_without_dir(source: &Source) {
    match source {
        Source::Legacy(path) => tracing::info!(path = %path.display(), "Imported legacy settings"),
        Source::File | Source::Defaults => tracing::debug!("Settings opened in memory only"),
    }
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
        .find(|path| path.join("resources").is_dir())
        .unwrap_or(manifest_dir)
        .to_path_buf()
}

/// Sets the process-wide base application data directory override.
///
/// Intended for platforms such as Android where `directories::ProjectDirs` cannot
/// resolve `$HOME` or XDG paths; subsequent calls after the first are ignored.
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
            category: category.as_str().to_owned(),
            field: field.to_owned(),
        })?;
    if !obj.contains_key(field) && !category.contains_field(field) {
        return Err(SettingsError::UnknownField {
            category: category.as_str().to_owned(),
            field: field.to_owned(),
        });
    }
    obj.insert(field.to_owned(), value);
    let Ok(parsed) = serde_json::from_value(current) else {
        return Err(SettingsError::TypeMismatch {
            category: category.as_str().to_owned(),
            field: field.to_owned(),
        });
    };
    *target = parsed;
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

fn validate_optional_enum_str(
    category: Category,
    field: &str,
    value: Value,
    allowed: &[&str],
    expected_desc: &str,
) -> SettingsResult<Value> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(raw) => {
            let norm = raw.trim().to_ascii_lowercase();
            if norm.is_empty() {
                Ok(Value::Null)
            } else if allowed.contains(&norm.as_str()) {
                Ok(Value::String(norm))
            } else {
                Err(SettingsError::InvalidValue {
                    category: category.as_str().to_owned(),
                    field: field.to_owned(),
                    reason: format!("expected {expected_desc}, got {raw:?}"),
                })
            }
        }
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            Err(SettingsError::TypeMismatch {
                category: category.as_str().to_owned(),
                field: field.to_owned(),
            })
        }
    }
}

fn validate_optional_trimmed_str(
    category: Category,
    field: &str,
    value: Value,
) -> SettingsResult<Value> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(Value::Null)
            } else {
                Ok(Value::String(trimmed.to_owned()))
            }
        }
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            Err(SettingsError::TypeMismatch {
                category: category.as_str().to_owned(),
                field: field.to_owned(),
            })
        }
    }
}

fn validate_setting_value(category: Category, field: &str, value: Value) -> SettingsResult<Value> {
    if category == Category::Scanning && field == "ortec_rbf_dir" {
        return validate_optional_trimmed_str(category, field, value);
    }
    if category == Category::Theme {
        return match field {
            "craft_scheme" => validate_optional_enum_str(
                category,
                field,
                value,
                &["flat", "quiet"],
                "\"flat\" or \"quiet\"",
            ),
            "craft_brightness" => validate_optional_enum_str(
                category,
                field,
                value,
                &["dark", "medium_dark", "medium_light", "light"],
                "\"dark\", \"medium_dark\", \"medium_light\", or \"light\"",
            ),
            "craft_density" => validate_optional_enum_str(
                category,
                field,
                value,
                &["compact", "comfortable"],
                "\"compact\" or \"comfortable\"",
            ),
            "craft_ui_font" => validate_ui_font(category, field, value),
            _ => Ok(value),
        };
    }
    Ok(value)
}

fn validate_ui_font(category: Category, field: &str, value: Value) -> SettingsResult<Value> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "" => Ok(Value::Null),
            "inter" | "suite" | "bundled" => Ok(Value::String("inter".into())),
            "system" => Ok(Value::String("system".into())),
            _ => Err(SettingsError::InvalidValue {
                category: category.as_str().to_owned(),
                field: field.to_owned(),
                reason: format!("expected \"inter\" or \"system\", got {raw:?}"),
            }),
        },
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            Err(SettingsError::TypeMismatch {
                category: category.as_str().to_owned(),
                field: field.to_owned(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(16))]
            #[test]
            fn prop_settings_font_size_toml_round_trip(font_size in 8_u32..32_u32) {
                let dir = std::env::temp_dir().join(format!("luracs_settings_prop_{}_{font_size}", std::process::id()));
                fs::create_dir_all(&dir).unwrap();
                let paths = Paths::with_overrides(
                    PathOverrides::new()
                        .base(dir.clone())
                        .config(dir.join("cfg"))
                        .appdata(dir.join("app"))
                        .last_opened_dir(dir.clone()),
                )
                .unwrap();
                let mut settings = Settings::with_paths(paths.clone());
                settings.theme.font_size = font_size;
                let file = dir.join("config.toml");
                settings.save_to(&file).unwrap();
                let raw = fs::read_to_string(&file).unwrap();
                let mut settings2 = Settings::with_paths(paths);
                settings2.load_from_str(&raw).unwrap();
                prop_assert_eq!(settings2.theme.font_size, font_size);
                drop(fs::remove_dir_all(&dir));
            }
        }
    }

    use super::*;

    fn test_paths(label: &str) -> (PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!("{label}_{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        (dir, paths)
    }

    #[test]
    fn paths_consolidated_single_base_and_library_dirs() {
        let mut app_root_fn: Option<fn(PathBuf)> = Some(set_app_data_root);
        assert!(app_root_fn.take().is_some());

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_paths_consolidated_{}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&dir));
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
        assert_eq!(paths.settings_file, root.join("config.toml"));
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

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn set_keybindings_rejects_invalid_entries() {
        let (dir, paths) = test_paths("luracs_test_keybindings_invalid");
        let mut settings = Settings::with_paths(paths);
        drop(settings.drain_events());

        // Unknown command ID is rejected with InvalidValue and leaves keybindings untouched.
        let mut bad_cmd = BTreeMap::new();
        bad_cmd.insert("nonexistent.command".to_owned(), "Ctrl+Shift+X".to_owned());
        let bad_cmd_err = settings.set_keybindings(bad_cmd).unwrap_err();
        assert!(matches!(
            bad_cmd_err,
            SettingsError::InvalidValue { category, field, .. }
                if category == "keybindings" && field == "nonexistent.command"
        ));
        assert_eq!(settings.keybindings.len(), 0);
        assert_eq!(settings.drain_events().len(), 0);

        // Malformed chord string is rejected with InvalidValue.
        let mut bad_chord = BTreeMap::new();
        bad_chord.insert("file.import".to_owned(), "Ctrl+NotAKey".to_owned());
        let bad_chord_err = settings.set_keybindings(bad_chord).unwrap_err();
        assert!(matches!(
            bad_chord_err,
            SettingsError::InvalidValue { category, field, .. }
                if category == "keybindings" && field == "file.import"
        ));
        assert_eq!(settings.keybindings.len(), 0);
        assert_eq!(settings.drain_events().len(), 0);

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn set_keybindings_normalizes_and_emits_event() {
        let (dir, paths) = test_paths("luracs_test_keybindings_settings");
        let mut settings = Settings::with_paths(paths);
        drop(settings.drain_events());

        // Valid overrides (rebind, unbind, and redundant default) normalize and emit SettingChanged.
        let mut valid = BTreeMap::new();
        valid.insert("file.import".to_owned(), "ctrl+shift+i".to_owned());
        valid.insert("help.documentation.open".to_owned(), String::new());
        valid.insert("file.exit".to_owned(), "Ctrl+Q".to_owned()); // matches default -> omitted
        settings.set_keybindings(valid).unwrap();

        assert_eq!(
            settings.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );
        assert_eq!(
            settings
                .keybindings
                .get("help.documentation.open")
                .map(String::as_str),
            Some("")
        );
        assert!(!settings.keybindings.contains_key("file.exit"));

        let evs = settings.drain_events();
        assert_eq!(evs.len(), 1);
        let changed = evs
            .first()
            .and_then(SettingsEvent::as_setting_changed)
            .expect("set_keybindings must emit SettingChanged");
        assert_eq!(changed.category, Category::Keybindings);
        assert_eq!(changed.field, "overrides");
        assert_eq!(
            changed.value.get("file.import").and_then(Value::as_str),
            Some("Ctrl+Shift+I")
        );

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn keybindings_update_and_load_filtering() {
        let (dir, paths) = test_paths("luracs_test_keybindings_update");
        let mut settings = Settings::with_paths(paths);
        drop(settings.drain_events());

        // Category::Keybindings via Settings::update error & success paths.
        let unknown_field_err = settings
            .update(Category::Keybindings, "other", Value::Null)
            .unwrap_err();
        assert!(matches!(
            unknown_field_err,
            SettingsError::UnknownField { category, field }
                if category == "keybindings" && field == "other"
        ));
        let type_mismatch_err = settings
            .update(Category::Keybindings, "overrides", Value::Bool(true))
            .unwrap_err();
        assert!(matches!(
            type_mismatch_err,
            SettingsError::TypeMismatch { category, field }
                if category == "keybindings" && field == "overrides"
        ));
        assert_eq!(settings.drain_events().len(), 0);

        settings
            .update(
                Category::Keybindings,
                "overrides",
                serde_json::json!({ "file.import": "Ctrl+Alt+I" }),
            )
            .unwrap();
        assert_eq!(
            settings.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Alt+I")
        );
        let update_evs = settings.drain_events();
        assert_eq!(update_evs.len(), 1);
        let update_changed = update_evs
            .first()
            .and_then(SettingsEvent::as_setting_changed)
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
        let dirty_toml = r#"
[keybindings]
"file.import" = "ctrl+shift+o"
"unknown.old.cmd" = "Ctrl+9"
"file.exit" = "Ctrl+BogusKey"
"#;
        settings.load_from_str(dirty_toml).unwrap();
        assert_eq!(settings.keybindings.len(), 1);
        assert_eq!(
            settings.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+O")
        );

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn settings_categories_and_field_updates() {
        for cat in Category::ALL {
            assert_ne!(cat.as_str(), "");
            assert_ne!(cat.display_name(), "");
            let first = *cat.fields().first().expect("category must have fields");
            assert!(cat.contains_field(first));
            assert_eq!(Category::of_field(first), Some(*cat));
        }
        assert!(!Category::Theme.contains_field("nonexistent"));
        assert_eq!(Category::of_field("no_such_field_xyz"), None);

        let (dir, paths) = test_paths("luracs_test_settings_fields");
        let mut settings = Settings::builder()
            .headless(true)
            .paths(paths)
            .temp(Temp::new())
            .load_from_disk(false)
            .build()
            .unwrap();

        settings
            .update(
                Category::Theme,
                "name",
                Value::String("light-catppuccin".into()),
            )
            .unwrap();
        settings
            .update(Category::Optimizer, "use_chi2_weight", Value::Bool(true))
            .unwrap();
        settings
            .update(Category::Optimizer, "integrate_bins", Value::Bool(true))
            .unwrap();
        assert_eq!(
            settings.get_field(Category::Optimizer, "integrate_bins"),
            Some(Value::Bool(true))
        );
        settings
            .update(Category::Importing, "load_calibration", Value::Bool(false))
            .unwrap();
        assert_eq!(
            settings.get_field(Category::Theme, "name"),
            Some(Value::String("light-catppuccin".into()))
        );
        assert!(settings.category_snapshot(Category::Theme).is_object());
        assert!(settings.category_snapshot(Category::Optimizer).is_object());
        assert!(matches!(
            settings.update(Category::Theme, "unknown", Value::Null),
            Err(SettingsError::UnknownField { .. })
        ));
        assert!(matches!(
            settings.update(Category::Theme, "name", Value::Bool(true)),
            Err(SettingsError::TypeMismatch { .. })
        ));

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn settings_save_load_and_shared_locks() {
        let dir = std::env::temp_dir().join("luracs_test_settings");
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).unwrap();

        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();

        let mut settings = Settings::builder()
            .headless(true)
            .paths(paths)
            .temp(Temp::new())
            .load_from_disk(false)
            .build()
            .unwrap();

        settings
            .update(
                Category::Theme,
                "name",
                Value::String("catppuccin-latte".into()),
            )
            .unwrap();
        for idx in 0_i32..15_i32 {
            settings.add_new_connection("Mock", &format!("MOCK:{idx}"));
        }
        settings.save().unwrap();
        settings.load().unwrap();

        let shared: SharedSettings = Arc::new(RwLock::new(settings));
        assert!(shared.read_settings().headless);
        shared.write_settings().headless = false;

        let evs = shared.write_settings().drain_events();
        assert!(evs.iter().any(|ev| ev.as_setting_changed().is_some()));
        assert!(
            evs.iter()
                .any(|ev| ev.as_latest_connection_updated().is_some())
        );

        let mut extra = Vec::new();
        shared.write_settings().drain_events_into(&mut extra);
        assert_eq!(extra.len(), 0);

        shared
            .write_settings()
            .paths
            .set_config(dir.join("cfg2.json"));
        shared.write_settings().paths.set_appdata(dir.join("app2"));

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn category_parsing_and_connections_queue() {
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
        for idx in 0..(Connections::MAX_ITEMS.saturating_add(3)) {
            conns.push(format!("dev{idx}"));
        }
        conns.push("dev5");
        assert_eq!(conns.recent.len(), Connections::MAX_ITEMS);
        assert_eq!(conns.recent.front().map(String::as_str), Some("dev3"));
        for idx in 0_i32..5_i32 {
            conns.recent.push_back(format!("extra{idx}"));
        }
        conns.trim();
        assert_eq!(conns.recent.len(), Connections::MAX_ITEMS);
    }

    #[test]
    fn settings_builder_and_file_roundtrip() {
        let dir = std::env::temp_dir().join("luracs_test_settings_roundtrip");
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();

        // Builder with load_from_disk on a missing file is OK
        let mut settings = Settings::builder()
            .paths(paths.clone())
            .load_from_disk(true)
            .build()
            .unwrap();
        assert!(!settings.headless);

        // Every field in every category can be re-written with its own value
        for cat in Category::ALL {
            assert!(settings.category_snapshot(*cat).is_object());
            for field in cat.fields() {
                if let Some(val) = settings.get_field(*cat, field) {
                    settings.update(*cat, field, val).unwrap();
                }
            }
        }
        let changed = settings.drain_events();
        assert!(
            changed
                .iter()
                .all(|ev| ev.as_latest_connection_updated().is_none())
        );
        assert!(changed.iter().all(|ev| ev.as_setting_changed().is_some()));

        // add_new_connection only tracks BLE connections
        settings.add_new_connection("RadiaCode-102", "USB");
        assert_eq!(settings.drain_events().len(), 0);
        settings.add_new_connection("RadiaCode-102", "BLE");
        settings.add_new_connection("RaySID", "BLE");
        let evs = settings.drain_events();
        assert_eq!(evs.len(), 2);
        assert_eq!(
            evs.get(1)
                .and_then(SettingsEvent::as_latest_connection_updated)
                .unwrap(),
            &["RadiaCode-102".to_owned(), "RaySID".to_owned()]
        );

        // Explicit save_to / load_from roundtrip, plus missing-file no-op
        let file = dir.join("explicit.toml");
        settings.save_to(&file).unwrap();
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load_from(dir.join("missing.toml")).unwrap();
        assert_eq!(reloaded.connections.recent.len(), 0);
        reloaded.load_from(&file).unwrap();
        assert_eq!(reloaded.connections.recent.len(), 2);
        let _err = reloaded.load_from_str("not = [valid toml").unwrap_err();

        // Read-only environment helpers
        assert!(home_dir().unwrap().is_absolute());
        assert!(runtime_base().exists());

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn theme_craft_overrides_backwards_compat_and_save() {
        // Partial config.toml without craft_scheme / craft_brightness deserializes cleanly.
        let partial_toml = r#"
schema_version = 1

[theme]
name = "catppuccin-mocha"
color_rotator_scheme = "Catppuccin"
font_size = 12
"#;
        let partial: SettingsFile = toml::from_str(partial_toml).unwrap();
        assert_eq!(partial.theme.name, "catppuccin-mocha");
        assert_eq!(partial.theme.font_size, 12);
        assert_eq!(partial.theme.craft_scheme, None);
        assert_eq!(partial.theme.craft_brightness, None);

        // When None, fields are omitted from serialized output.
        let serialized_default = serde_json::to_value(&partial.theme).unwrap();
        assert!(serialized_default.get("craft_scheme").is_none());
        assert!(serialized_default.get("craft_brightness").is_none());

        // Round-trip when populated + Settings::update support on None fields.
        let (dir, paths) = test_paths("luracs_test_craft_settings");
        let mut settings = Settings::with_paths(paths.clone());
        settings
            .update(
                Category::Theme,
                "craft_scheme",
                Value::String("quiet".into()),
            )
            .unwrap();
        settings
            .update(
                Category::Theme,
                "craft_brightness",
                Value::String("medium_dark".into()),
            )
            .unwrap();
        assert_eq!(settings.theme.craft_scheme.as_deref(), Some("quiet"));
        assert_eq!(
            settings.theme.craft_brightness.as_deref(),
            Some("medium_dark")
        );

        settings.save().unwrap();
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

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn theme_craft_density_font_and_keybindings_roundtrip() {
        let (dir, paths) = test_paths("luracs_test_craft_density_font");
        let mut reloaded = Settings::with_paths(paths);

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

        // craft_ui_font validation, update, and round-trip
        assert_eq!(reloaded.theme.craft_ui_font, None);
        reloaded
            .update(
                Category::Theme,
                "craft_ui_font",
                Value::String("system".into()),
            )
            .unwrap();
        assert_eq!(reloaded.theme.craft_ui_font.as_deref(), Some("system"));
        assert!(matches!(
            reloaded.update(
                Category::Theme,
                "craft_ui_font",
                Value::String("comic_sans".into()),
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
        assert_eq!(reloaded2.theme.craft_ui_font.as_deref(), Some("system"));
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

        // Unknown top-level tables in config.toml must still load cleanly.
        let unknown_table_toml = r#"
schema_version = 1

[theme]
font_size = 15

[workspace]
loaded_spectra = ["a"]
roi_regions = []
"#;
        reloaded2.load_from_str(unknown_table_toml).unwrap();
        assert_eq!(reloaded2.theme.font_size, 15);

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn craft_settings_toml_comment_preservation_memory_and_recovery() {
        let (dir, paths) = test_paths("luracs_test_craft_settings_store");

        // 1. Hand-written comment + unknown key survive load -> edit -> save.
        let initial = "# User custom comment\nschema_version = 1\n\n[theme]\nfont_size = 14\n\n[custom_section]\nkeep_me = true\n";
        fs::write(&paths.settings_file, initial).unwrap();

        let mut settings = Settings::with_paths(paths.clone());
        settings.load().unwrap();
        assert_eq!(settings.theme.font_size, 14);
        settings.theme.font_size = 18;
        settings.save().unwrap();

        let saved_text = fs::read_to_string(&paths.settings_file).unwrap();
        assert!(saved_text.contains("# User custom comment"));
        assert!(saved_text.contains("keep_me = true"));
        assert!(saved_text.contains("font_size = 18"));
        assert!(saved_text.contains("schema_version = 1"));
        assert!(paths.config.join("config.toml.bak").exists());

        // 2. Damaged config.toml is moved aside and defaults are loaded without error.
        let bad_dir = dir.join("cfg_damaged");
        let bad_paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(bad_dir.clone())
                .appdata(dir.join("app_damaged"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        fs::write(&bad_paths.settings_file, "this is = [broken toml").unwrap();
        let mut recovered = Settings::with_paths(bad_paths);
        recovered.load().unwrap();
        assert_eq!(recovered.theme.font_size, Theme::default().font_size);
        let has_broken_copy = fs::read_dir(&bad_dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("config.broken-") && name.ends_with(".toml")
            });
        assert!(has_broken_copy, "damaged config.toml must be moved aside");

        // 3. In-memory store never reads or writes disk.
        let mem_dir = dir.join("cfg_mem");
        let mem_paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(mem_dir)
                .appdata(dir.join("app_mem"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let mut mem = Settings::builder()
            .paths(mem_paths.clone())
            .in_memory(true)
            .load_from_disk(true)
            .build()
            .unwrap();
        mem.theme.font_size = 22;
        mem.save().unwrap();
        assert!(
            !mem_paths.settings_file.exists(),
            "in-memory settings must not write config.toml"
        );

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn ortec_rbf_dir_settings_round_trip_and_backward_compat() {
        let (dir, paths) = test_paths("luracs_test_ortec_rbf_dir");
        let mut settings = Settings::with_paths(paths);

        // Missing ortec_rbf_dir in legacy TOML defaults cleanly to None.
        settings
            .load_from_str("[scanning]\nui_scan_length = 7\n")
            .unwrap();
        assert_eq!(settings.scanning.ui_scan_length, 7);
        assert_eq!(settings.scanning.ortec_rbf_dir, None);

        // Updating trims whitespace and persists in TOML; blank string clears back to None.
        settings
            .update(
                Category::Scanning,
                "ortec_rbf_dir",
                serde_json::json!("  /opt/ortec/firmware  "),
            )
            .unwrap();
        assert_eq!(
            settings.scanning.ortec_rbf_dir.as_deref(),
            Some("/opt/ortec/firmware")
        );
        let serialized = toml::to_string(&settings.to_file()).unwrap();
        assert!(serialized.contains("ortec_rbf_dir = \"/opt/ortec/firmware\""));

        settings
            .update(
                Category::Scanning,
                "ortec_rbf_dir",
                serde_json::json!("   "),
            )
            .unwrap();
        assert_eq!(settings.scanning.ortec_rbf_dir, None);

        drop(fs::remove_dir_all(&dir));
    }
}
