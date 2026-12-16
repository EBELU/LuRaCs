#![allow(dead_code, reason = "settings API used by tests and staged UI")]

//! Application-wide settings, per-user directory resolution, and settings change events.
//!
//! Settings are organized into logical [`Category`] sections that serialize 1:1
//! into `settings.json` via [`SettingsFile`]. [`Paths`] and [`Temp`] hold
//! runtime-only state and are never serialized.
//!
//! [`Settings`] buffers mutations in a <code>VecDeque<[SettingsEvent]></code> drained by
//! the UI or [`crate::AppCore`] on each tick.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::theme::ColorScheme;

/// Errors returned by settings path discovery, persistence, and dynamic field updates.
#[derive(Debug, Error)]
pub enum SettingsError {
    /// Filesystem I/O failure while creating directories or reading/writing `settings.json`.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// JSON serialization or deserialization failure.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Operating system home or per-user config directory could not be resolved.
    #[error("cannot determine user home / data directory")]
    NoHomeDir,
    /// Category string did not match any [`Category`] variant.
    #[error("unknown settings category: {0}")]
    UnknownCategory(String),
    /// Field name does not exist in the target [`Category`].
    #[error("unknown field {field:?} in category {category:?}")]
    UnknownField {
        /// Machine identifier of the target category.
        category: String,
        /// Unrecognized field name.
        field: String,
    },
    /// JSON value could not be deserialized into the target field's Rust type.
    #[error("value type mismatch when updating {category}.{field}")]
    TypeMismatch {
        /// Machine identifier of the target category.
        category: String,
        /// Field name whose type did not match the supplied JSON value.
        field: String,
    },
}

/// Convenience result alias for settings operations.
pub type SettingsResult<T> = std::result::Result<T, SettingsError>;

/// Logical group of settings corresponding to one UI section and one top-level key in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Theme name, spectrum color rotator scheme, and base font size.
    Theme,
    /// Spectrum and map plot rendering options.
    Plotting,
    /// Automatic sidecar loading on spectrum/instrument import.
    Importing,
    /// Acquisition polling intervals and BLE scan durations.
    Scanning,
    /// GPS sampling rate, map point styling, and extra metadata flags.
    Gps,
    /// Peak-fitting optimizer iteration and convergence parameters.
    Optimizer,
    /// Rolling buffer depth for real-time numeric readouts.
    RealTime,
    /// Spectrogram history depth and ROI overlay persistence.
    Spectrogram,
    /// Logging verbosity, buffer size, and output destinations.
    Logging,
    /// Recently used BLE device connection names.
    Connections,
    /// Last-used paths, URLs, and addresses from the previous session.
    Session,
}

impl Category {
    /// Every category in UI display order.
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
    ];

    /// Returns the machine-stable `snake_case` identifier used as the JSON key for this category.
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
        }
    }

    /// Returns the human-readable heading displayed for this category in the settings UI.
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
        }
    }

    /// Returns all field names belonging to this category in declaration order.
    pub const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Theme => &["name", "color_rotator_scheme", "font_size"],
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
        }
    }

    /// Returns `true` if `field` belongs to this category.
    pub fn contains_field(self, field: &str) -> bool {
        self.fields().contains(&field)
    }

    /// Finds the category that owns `field` (field names are unique across all categories).
    pub fn of_field(field: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.contains_field(field))
    }
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.display_name())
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

/// Color theme, font size, and spectrum color-rotator palette settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// Selected theme identifier (built-in name or stem of a file in [`Paths::themes`]).
    pub name: String,
    /// Palette used by [`crate::theme::ColorRotator`] when assigning spectrum colors.
    pub color_rotator_scheme: ColorScheme,
    /// Base UI font size in logical points.
    pub font_size: u32,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            name: crate::theme::names::DEFAULT.into(),
            color_rotator_scheme: ColorScheme::Catppuccin,
            font_size: 10,
        }
    }
}

/// Spectrum and map plot rendering preferences.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Plotting {
    /// Draw spectrum outlines with a stroke pen.
    pub pen: bool,
    /// Fill the area underneath spectrum curves.
    pub brush: bool,
    /// Default upper bound on the spectrum plot energy axis in `keV`.
    pub energy_max: f64,
    /// Display spectra in separate tabs instead of a single stacked plot.
    pub tabbed_spectrum_view: bool,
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

/// Automatic sidecar loading options applied when importing spectra or instruments.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Importing {
    /// Automatically import ROIs embedded in or paired with spectrum files.
    pub load_rois: bool,
    /// Automatically load or register instrument metadata found during import.
    pub load_instrument: bool,
    /// Automatically apply energy/efficiency calibration from imported files.
    pub load_calibration: bool,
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

/// Acquisition polling intervals and BLE discovery scan durations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Scanning {
    /// Delay between real-time status/count-rate polls in seconds.
    pub update_loop_delay_s: f64,
    /// Delay between spectrum readout polls in seconds.
    pub spectrum_update_delay_s: f64,
    /// BLE discovery scan duration in seconds for interactive GUI scans.
    pub ui_scan_length: u32,
    /// BLE discovery scan duration in seconds for headless/CLI scans.
    pub headless_scan_length: u32,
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

/// GPS sampling cadence and map visualization/logging options.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Gps {
    /// Target GPS sampling frequency in Hz.
    pub sample_frequency: f64,
    /// Alpha channel (`0..=255`) for plotted map track points.
    pub point_alpha: u8,
    /// Minimum interval in seconds between automatic map recentering updates.
    pub move_to_current_max_rate_s: f64,
    /// Persist extended GPS fix fields (altitude, speed, dilution) in spectrogram rows.
    pub save_extra_gps_data: bool,
    /// Persist live/real measurement timing fields alongside spectrogram rows.
    pub save_extra_measurement_time_data: bool,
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

/// Peak-fitting nonlinear optimizer parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Optimizer {
    /// Maximum number of optimizer iterations per ROI fit.
    pub max_iter: usize,
    /// Relative convergence tolerance for the fit objective.
    pub tolerance: f64,
    /// Weight residuals by inverse Poisson variance (`1 / y`) when `true`.
    pub use_chi2_weight: bool,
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

/// Rolling history configuration for real-time numeric readouts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RealTime {
    /// Number of recent count-rate/dose-rate samples retained in the live readout buffer.
    pub values_buffer_length: usize,
}

impl Default for RealTime {
    fn default() -> Self {
        Self {
            values_buffer_length: 60,
        }
    }
}

/// Spectrogram history depth and ROI overlay duration settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Spectrogram {
    /// Maximum number of recent acquisition rows retained in the in-memory spectrogram buffer.
    pub history_length: usize,
    /// Duration in seconds that ROI markers remain overlaid on the spectrogram.
    pub roi_display_duration_s: f64,
}

impl Default for Spectrogram {
    fn default() -> Self {
        Self {
            history_length: 256,
            roi_display_duration_s: 60.0,
        }
    }
}

/// Logging verbosity, ring-buffer size, and output destination flags.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Logging {
    /// Emit verbose per-step diagnostics during peak-fitting calculations.
    pub verbose_calculations: bool,
    /// Maximum number of log lines retained in memory.
    pub buffer_length: usize,
    /// Forward panics to `tracing::error!` when `true`.
    pub catch_exceptions: bool,
    /// Append log lines to `<temp_dir>/luracs.log` when `true`.
    pub write_to_file: bool,
    /// Emit formatted log lines to stdout/stderr when `true`.
    pub write_to_console: bool,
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

/// Bounded queue of recently used BLE connection names.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Connections {
    /// Recently connected BLE device identifiers (oldest first, at most [`Self::MAX_ITEMS`]).
    pub recent: VecDeque<String>,
}

impl Connections {
    /// Maximum number of remembered connections.
    pub const MAX_ITEMS: usize = 10;

    /// Appends `name` if not already present, evicting the oldest entry to stay within [`Self::MAX_ITEMS`].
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

    /// Trims [`Self::recent`] from the front so its length does not exceed [`Self::MAX_ITEMS`].
    pub fn trim(&mut self) {
        while self.recent.len() > Self::MAX_ITEMS {
            self.recent.pop_front();
        }
    }
}

/// Last-used paths, URLs, and addresses remembered from the previous session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Last tile server URL selected in the map view.
    pub last_map_url: String,
    /// Last detector response matrix file selected for deconvolution.
    pub last_deconv_response_file: String,
    /// Last network host/IP entered for TCP/UDP instrument connections.
    pub last_network_ip: String,
    /// Most recently opened spectrum/project files (newest first, capped at 10).
    pub recent_files: Vec<PathBuf>,
}

impl Session {
    /// Prepends `path` to [`Self::recent_files`], deduplicating and truncating to 10 entries.
    pub fn record_recent_file(&mut self, path: &Path) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(10);
    }
}

/// On-disk schema of `settings.json`, mirroring [`Settings`] without runtime-only fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsFile {
    /// Theme and palette preferences.
    pub theme: Theme,
    /// Plot rendering preferences.
    pub plotting: Plotting,
    /// Import behavior preferences.
    pub importing: Importing,
    /// Acquisition and scan timing preferences.
    pub scanning: Scanning,
    /// GPS and map preferences.
    pub gps: Gps,
    /// Peak-fit optimizer preferences.
    pub optimizer: Optimizer,
    /// Real-time numeric readout buffer preferences.
    pub real_time: RealTime,
    /// Spectrogram buffer and overlay preferences.
    pub spectrogram: Spectrogram,
    /// Logging output preferences.
    pub logging: Logging,
    /// Recent BLE connection names.
    pub connections: Connections,
    /// Last-session paths and addresses.
    pub session: Session,
}

/// Resolved per-user and bundled resource file locations (rebuilt each launch; never serialized).
#[derive(Debug, Clone)]
pub struct Paths {
    /// Application root containing `resources/`.
    pub base: PathBuf,
    /// Per-user root directory for persistent libraries.
    pub appdata: PathBuf,
    /// Per-user configuration directory containing `settings.json` and `app.ron`.
    pub config: PathBuf,
    /// Bundled static resources directory (`<base>/resources`).
    pub resources: PathBuf,
    /// Bundled theme files directory (`<resources>/themes`).
    pub themes: PathBuf,
    /// Bundled nuclide reference data directory (`<resources>/nuclide_data`).
    pub nuclide_data: PathBuf,
    /// Path to the bundled bibliography Markdown file.
    pub bibliography: PathBuf,
    /// Directory containing bundled documentation files.
    pub documentation_dir: PathBuf,

    /// Directory storing saved spectra.
    pub spectrum_library: PathBuf,
    /// Directory storing SQLite spectrogram databases.
    pub spectrogram_library: PathBuf,
    /// Directory storing saved ROI JSON files.
    pub roi_library: PathBuf,
    /// Directory storing exported datalogs.
    pub datalog_library: PathBuf,
    /// Directory storing per-serial-number instrument profiles.
    pub unique_instrument_library: PathBuf,
    /// Directory storing generic instrument model profiles.
    pub generic_instrument_library: PathBuf,
    /// Directory storing third-party detector driver definitions.
    pub third_party_drivers_library: PathBuf,
    /// Full path to `settings.json`.
    pub settings_file: PathBuf,
    /// Full path to `app.ron` UI persistence state.
    pub persistence_file: PathBuf,

    /// Default directory shown in file open/save dialogs.
    pub last_opened_dir: PathBuf,
}

/// Optional directory overrides for [`Paths::with_overrides`], primarily used in tests and embedded setups.
#[derive(Debug, Clone, Default)]
pub struct PathOverrides {
    /// Override for [`Paths::base`].
    pub base: Option<PathBuf>,
    /// Override for [`Paths::config`].
    pub config: Option<PathBuf>,
    /// Override for [`Paths::appdata`].
    pub appdata: Option<PathBuf>,
    /// Override for [`Paths::last_opened_dir`].
    pub last_opened_dir: Option<PathBuf>,
}

impl PathOverrides {
    /// Creates an empty set of path overrides.
    pub fn new() -> Self {
        Self::default()
    }
    /// Overrides the application base directory.
    pub fn base(mut self, p: impl Into<PathBuf>) -> Self {
        self.base = Some(p.into());
        self
    }
    /// Overrides the configuration directory.
    pub fn config(mut self, p: impl Into<PathBuf>) -> Self {
        self.config = Some(p.into());
        self
    }
    /// Overrides the application data directory.
    pub fn appdata(mut self, p: impl Into<PathBuf>) -> Self {
        self.appdata = Some(p.into());
        self
    }
    /// Overrides the initial file-dialog directory.
    pub fn last_opened_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.last_opened_dir = Some(p.into());
        self
    }
}

impl Paths {
    /// Discovers platform-appropriate directories and creates all required library subdirectories.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoHomeDir`] if the user home/config directory cannot be resolved,
    /// or [`SettingsError::Io`] if creating any directory fails.
    pub fn new() -> SettingsResult<Self> {
        Self::with_overrides(PathOverrides::default())
    }

    /// Resolves paths using any supplied [`PathOverrides`] and creates missing library directories.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoHomeDir`] if a non-overridden home/config directory cannot be
    /// resolved, or [`SettingsError::Io`] if directory creation fails.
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

    /// Updates [`Self::config`] and recalculates [`Self::settings_file`] and [`Self::persistence_file`].
    pub fn set_config(&mut self, path: impl Into<PathBuf>) {
        self.config = path.into();
        self.settings_file = self.config.join("settings.json");
        self.persistence_file = self.config.join("app.ron");
    }

    /// Updates [`Self::appdata`] and recalculates all derived library subdirectories.
    pub fn set_appdata(&mut self, path: impl Into<PathBuf>) {
        self.appdata = path.into();
        self.refresh_appdata_derived();
    }

    /// Creates all seven library subdirectories under [`Self::appdata`] if they do not exist.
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
}

static APP_DATA_ROOT_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Overrides the per-user application data root directory (used on Android where `$HOME`/XDG is unavailable).
pub fn set_app_data_root(path: PathBuf) {
    drop(APP_DATA_ROOT_OVERRIDE.set(path));
}

fn ensure_dir(p: PathBuf) -> SettingsResult<PathBuf> {
    fs::create_dir_all(&p)?;
    Ok(p)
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

/// Transient, non-persisted UI toggle flags reset on each application launch.
#[derive(Debug, Clone, Default)]
pub struct Temp {
    /// Whether the spectrum crosshair cursor is active.
    pub spectrum_view_cursor: bool,
    /// Whether nuclide emission lines snap to the cursor energy.
    pub spectrum_view_emission_lines_to_cursor: bool,
    /// Whether ROI labels are drawn over the spectrum plot.
    pub spectrum_view_show_roi_labels: bool,
    /// Whether dose/activity readouts use SI units (`Sv`, `Bq`) instead of legacy units.
    pub is_si: bool,
}

impl Temp {
    /// Creates the default runtime UI toggles.
    pub const fn new() -> Self {
        Self {
            spectrum_view_cursor: false,
            spectrum_view_emission_lines_to_cursor: true,
            spectrum_view_show_roi_labels: true,
            is_si: false,
        }
    }
}

/// Payload describing a single setting field mutation.
#[derive(Debug, Clone)]
pub struct SettingChanged {
    /// Category containing the modified field.
    pub category: Category,
    /// Snake-case name of the modified field.
    pub field: String,
    /// New JSON value written to the field.
    pub value: Value,
}

/// Events emitted by [`Settings`] when configuration values or recent connections change.
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    /// A single field within a [`Category`] was updated via [`Settings::update`].
    SettingChanged(SettingChanged),
    /// The list of recently used BLE connection names changed.
    LatestConnectionUpdated(Vec<String>),
}

impl SettingsEvent {
    /// Returns the inner [`SettingChanged`] payload if this event is [`Self::SettingChanged`].
    pub const fn as_setting_changed(&self) -> Option<&SettingChanged> {
        match self {
            Self::SettingChanged(c) => Some(c),
            _ => None,
        }
    }

    /// Returns the recent-connections slice if this event is [`Self::LatestConnectionUpdated`].
    pub fn as_latest_connection_updated(&self) -> Option<&[String]> {
        match self {
            Self::LatestConnectionUpdated(v) => Some(v),
            _ => None,
        }
    }
}

/// In-memory application configuration combining persisted categories with runtime paths and toggles.
///
/// # Examples
///
/// ```
/// use luracs_core::{Category, PathOverrides, Paths, Settings};
/// use serde_json::json;
///
/// let dir = std::env::temp_dir().join("luracs_doctest_settings");
/// let paths = Paths::with_overrides(
///     PathOverrides::new()
///         .base(&dir)
///         .config(dir.join("config"))
///         .appdata(dir.join("appdata"))
///         .last_opened_dir(&dir),
/// )?;
///
/// let mut settings = Settings::with_paths(paths);
/// settings.update(Category::Optimizer, "max_iter", json!(500))?;
/// assert_eq!(settings.optimizer.max_iter, 500);
/// assert_eq!(settings.drain_events().len(), 1);
/// # let _ = std::fs::remove_dir_all(&dir);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Settings {
    /// Theme and palette preferences.
    pub theme: Theme,
    /// Plot rendering preferences.
    pub plotting: Plotting,
    /// Automatic import sidecar preferences.
    pub importing: Importing,
    /// Acquisition polling and scan duration preferences.
    pub scanning: Scanning,
    /// GPS sampling and map preferences.
    pub gps: Gps,
    /// Peak-fit optimizer preferences.
    pub optimizer: Optimizer,
    /// Real-time numeric readout buffer preferences.
    pub real_time: RealTime,
    /// Spectrogram history and ROI overlay preferences.
    pub spectrogram: Spectrogram,
    /// Logging verbosity and destination preferences.
    pub logging: Logging,
    /// Recently used BLE connection names.
    pub connections: Connections,
    /// Last-session paths and addresses.
    pub session: Session,

    /// Whether the application is running without a GUI.
    pub headless: bool,
    /// Resolved filesystem paths for config, libraries, and bundled resources.
    pub paths: Paths,
    /// Transient runtime UI toggles.
    pub temp: Temp,

    events: VecDeque<SettingsEvent>,
}

impl Settings {
    /// Discovers platform paths and constructs default settings.
    ///
    /// # Errors
    ///
    /// Returns an error if [`Paths::new`] fails to resolve or create directories.
    pub fn new() -> SettingsResult<Self> {
        Ok(Self::with_paths(Paths::new()?))
    }

    /// Constructs default settings using caller-supplied [`Paths`].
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

            headless: false,
            paths,
            temp: Temp::new(),

            events: VecDeque::new(),
        }
    }

    /// Returns a [`SettingsBuilder`] for fluent construction.
    pub fn builder() -> SettingsBuilder {
        SettingsBuilder::new()
    }

    /// Drains and returns all pending [`SettingsEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SettingsEvent> {
        self.events.drain(..).collect()
    }

    /// Appends all pending [`SettingsEvent`] values into `out`, leaving the internal queue empty.
    pub fn drain_events_into(&mut self, out: &mut Vec<SettingsEvent>) {
        out.extend(self.events.drain(..));
    }

    /// Loads settings from `self.paths.settings_file`; a missing file is treated as a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] on read failure or [`SettingsError::Json`] if the file is invalid JSON.
    pub fn load(&mut self) -> SettingsResult<()> {
        let path = self.paths.settings_file.clone();
        self.load_from(path)
    }

    /// Loads settings from `path`; a missing file leaves defaults intact and returns `Ok(())`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] on read failure or [`SettingsError::Json`] if the file is invalid JSON.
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

    /// Parses a JSON settings document, updates all persisted categories, trims connections, and emits a connection update event.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Json`] if `text` is not valid [`SettingsFile`] JSON.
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
        self.connections.trim();
        self.emit_latest_connections();
        Ok(())
    }

    /// Persists all serializable categories as pretty-printed JSON to `self.paths.settings_file`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Json`] or [`SettingsError::Io`] if serialization or writing fails.
    pub fn save(&self) -> SettingsResult<()> {
        self.save_to(&self.paths.settings_file)
    }

    /// Persists all serializable categories as pretty-printed JSON to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Json`] or [`SettingsError::Io`] if serialization or writing fails.
    pub fn save_to(&self, path: impl AsRef<Path>) -> SettingsResult<()> {
        let path = path.as_ref();
        let file = self.to_file();
        let text = serde_json::to_string_pretty(&file)?;
        fs::write(path, text)?;
        tracing::debug!(path = %path.display(), "Saved settings");
        Ok(())
    }

    /// Clones all persisted categories into a serializable [`SettingsFile`] snapshot.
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
        }
    }

    /// Updates a single field within `category` by name and emits [`SettingsEvent::SettingChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::UnknownField`] if `field` is not a member of `category`,
    /// [`SettingsError::TypeMismatch`] if `value` does not match the field's Rust type,
    /// or [`SettingsError::Json`] on serialization failure.
    pub fn update(&mut self, category: Category, field: &str, value: Value) -> SettingsResult<()> {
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
        }
        self.emit(SettingsEvent::SettingChanged(SettingChanged {
            category,
            field: field.to_string(),
            value,
        }));
        Ok(())
    }

    /// Serializes all fields of `category` into a JSON object [`Value`].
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
        }
        .unwrap_or(Value::Null)
    }

    /// Reads the current value of `field` inside `category` as a JSON [`Value`].
    pub fn get_field(&self, category: Category, field: &str) -> Option<Value> {
        self.category_snapshot(category).get(field).cloned()
    }

    /// Records `wrapper_name` in recent connections when `connection_name == "BLE"` and emits an update event.
    pub fn add_new_connection(&mut self, wrapper_name: &str, connection_name: &str) {
        if connection_name != "BLE" {
            return;
        }
        self.connections.push(wrapper_name.to_string());
        self.emit_latest_connections();
    }
    fn emit(&mut self, event: SettingsEvent) {
        self.events.push_back(event);
    }
    fn emit_latest_connections(&mut self) {
        self.emit(SettingsEvent::LatestConnectionUpdated(
            self.connections.recent.iter().cloned().collect(),
        ));
    }
}

/// Fluent builder for constructing a [`Settings`] instance with optional overrides and disk loading.
#[derive(Debug, Default)]
pub struct SettingsBuilder {
    headless: Option<bool>,
    paths: Option<Paths>,
    temp: Option<Temp>,
    load_from_disk: bool,
}

impl SettingsBuilder {
    /// Creates a new builder with default options.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets whether the application runs in headless mode.
    pub const fn headless(mut self, v: bool) -> Self {
        self.headless = Some(v);
        self
    }
    /// Supplies explicit [`Paths`] instead of discovering platform defaults.
    pub fn paths(mut self, v: Paths) -> Self {
        self.paths = Some(v);
        self
    }
    /// Supplies initial runtime [`Temp`] toggles.
    pub const fn temp(mut self, v: Temp) -> Self {
        self.temp = Some(v);
        self
    }
    /// Controls whether [`Self::build`] calls [`Settings::load`] after construction.
    pub const fn load_from_disk(mut self, v: bool) -> Self {
        self.load_from_disk = v;
        self
    }

    /// Builds the [`Settings`] instance, discovering paths and loading from disk if configured.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`Paths::new`] or [`Settings::load`].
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
}

// ===========================================================================
// Generic field updater
// ===========================================================================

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
    if !obj.contains_key(field) {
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

/// Thread-safe handle to [`Settings`] shared across managers and UI threads.
pub type SharedSettings = Arc<RwLock<Settings>>;

/// Ergonomic lock-acquisition helpers for [`SharedSettings`].
pub trait SharedSettingsExt {
    /// Acquires a shared read lock on the underlying [`Settings`].
    ///
    /// # Panics
    ///
    /// Panics if the `RwLock` is poisoned.
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings>;

    /// Acquires an exclusive write lock on the underlying [`Settings`].
    ///
    /// # Panics
    ///
    /// Panics if the `RwLock` is poisoned.
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings>;
}

impl SharedSettingsExt for SharedSettings {
    fn read_settings(&self) -> RwLockReadGuard<'_, Settings> {
        self.read().expect("settings lock poisoned")
    }
    fn write_settings(&self) -> RwLockWriteGuard<'_, Settings> {
        self.write().expect("settings lock poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(lib.is_dir(), "expected library dir to be created: {}", lib.display());
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_legacy_workspace_key_loads_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_legacy_workspace_{}",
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
        let legacy_json =
            r#"{"theme":{"font_size":15},"workspace":{"loaded_spectra":["a"],"roi_regions":[]}}"#;
        s.load_from_str(legacy_json).unwrap();
        assert_eq!(s.theme.font_size, 15);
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
