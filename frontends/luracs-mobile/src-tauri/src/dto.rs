//! Serializable camelCase JSON Data Transfer Objects (DTOs) for Tier-2 bootstrap/events
//! and Tier-3 Tauri command requests and responses.
//!
//! All floating-point fields are sanitized through [`finite_opt`] / [`finite_or`] before
//! crossing IPC so `NaN` and `±Infinity` never break JSON serialization.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri_plugin_luracs_android::{ImportedSafFile, SavedFileResult, UsbAttachmentEvent};

pub use crate::pmtiles::PmtilesHeaderInfoDto;
pub use crate::resources::DocTopicDto;

/// Converts non-finite floats (`NaN`, `±Infinity`) into `None` so JSON serialization never fails.
#[inline]
pub fn finite_opt(v: f64) -> Option<f64> {
    // INVARIANT: `serde_json` cannot represent NaN/Infinity; all DTO floats must be sanitized here.
    v.is_finite().then_some(v)
}

/// Replaces non-finite floats (`NaN`, `±Infinity`) with `fallback`.
#[inline]
pub fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

/// Maps every element of `slice` through [`finite_or`] with `0.0` as fallback.
#[inline]
pub fn sanitize_f64_vec(slice: &[f64]) -> Vec<f64> {
    slice.iter().map(|&v| finite_or(v, 0.0)).collect()
}

/// Maps every element of `slice` through [`finite_opt`], encoding non-finite values as `None`.
#[inline]
pub fn sanitize_f64_opt_vec(slice: &[f64]) -> Vec<Option<f64>> {
    slice.iter().map(|&v| finite_opt(v)).collect()
}

/// Formats a [`luracs_domain::Color`] as `#rrggbb` (when opaque) or `#rrggbbaa`.
pub fn color_to_hex(c: luracs_domain::Color) -> String {
    let [r, g, b, a] = c.to_array();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// Parses a `#RRGGBB` or `#RRGGBBAA` (leading `#` optional) hex color string into [`luracs_domain::Color`].
///
/// # Errors
///
/// Returns an error message if `raw` does not contain 6 or 8 valid hexadecimal digits.
///
/// # Examples
///
/// ```
/// use luracs_mobile_lib::dto::{color_to_hex, parse_hex_color};
///
/// let c = parse_hex_color("#40c0ff").unwrap();
/// assert_eq!(color_to_hex(c), "#40c0ff");
/// assert!(parse_hex_color("not-a-color").is_err());
/// ```
pub fn parse_hex_color(raw: &str) -> Result<luracs_domain::Color, String> {
    let s = raw.trim().strip_prefix('#').unwrap_or_else(|| raw.trim());
    match s.len() {
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            let g = u8::from_str_radix(&s[2..4], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            let b = u8::from_str_radix(&s[4..6], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            Ok(luracs_domain::Color::from_rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&s[0..2], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            let g = u8::from_str_radix(&s[2..4], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            let b = u8::from_str_radix(&s[4..6], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            let a = u8::from_str_radix(&s[6..8], 16)
                .map_err(|_| format!("invalid hex color: {raw}"))?;
            Ok(luracs_domain::Color::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => Err(format!(
            "invalid hex color (expected #RRGGBB or #RRGGBBAA): {raw}"
        )),
    }
}

/// Feature flags indicating which hardware settings a connected detector supports.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorCapabilitiesDto {
    /// Whether the detector accepts on-device energy calibration writes.
    pub supports_calibration: bool,
    /// Whether the detector exposes high-voltage (HV) and amplifier gain controls.
    pub supports_hv_and_amp: bool,
}

/// Real-time count-rate and dose-rate telemetry snapshot for a detector.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorRealTimeDto {
    /// Instantaneous count rate in counts per second (CPS).
    pub cps: f64,
    /// Instantaneous ambient dose rate in µSv/h.
    pub dr: f64,
    /// Fractional or percentage dead time, if reported by the detector.
    pub dead_time: Option<f64>,
    /// Statistical uncertainty on [`Self::cps`] in CPS, if reported.
    pub cps_error: Option<f64>,
    /// Statistical uncertainty on [`Self::dr`] in µSv/h, if reported.
    pub dr_error: Option<f64>,
    /// Unix timestamp in seconds when the reading was recorded.
    pub timestamp: f64,
}

/// Hardware health and high-voltage/amplifier status snapshot for a detector.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorStatusDto {
    /// Battery charge percentage (`0..=100`), if battery-powered.
    pub battery: Option<u8>,
    /// Detector or crystal temperature in °C, if reported.
    pub temperature: Option<f64>,
    /// Whether the detector is currently charging.
    pub charging: bool,
    /// Accumulated total dose reported by the device (in µSv), if available.
    pub total_dose: Option<f64>,
    /// Total device uptime in seconds, if available.
    pub total_uptime: Option<f64>,
    /// Measured high-voltage bias in volts (V), if reported.
    pub voltage: Option<f64>,
    /// Target high-voltage setpoint in volts (V), if reported.
    pub desired_voltage: Option<f64>,
    /// Lower-level discriminator (LLD) threshold, if reported.
    pub lower_level_discriminator: Option<f64>,
    /// Upper-level discriminator (ULD) threshold, if reported.
    pub upper_level_discriminator: Option<f64>,
    /// Fine amplifier gain setting, if reported.
    pub fine_gain: Option<f64>,
    /// Unix timestamp in seconds when the status package was recorded.
    pub timestamp: f64,
}

/// Complete UI summary for a connected or connecting radiation detector.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorSummaryDto {
    /// Unique detector name in `RunManager`.
    pub name: String,
    /// Hardware model string (e.g. `"RadiaCode-103"`).
    pub model: String,
    /// Number of MCA spectrum channels.
    pub channels: usize,
    /// Transport type debug label (e.g. `"Ble"`, `"Usb"`, `"Network"`, `"Mock"`).
    pub connection_type: String,
    /// Current `DeviceState` debug label.
    pub state: String,
    /// Whether the detector is actively acquiring data.
    pub acquiring: bool,
    /// Supported hardware configuration capabilities.
    pub capabilities: DetectorCapabilitiesDto,
    /// Latest hardware status snapshot, if received.
    pub status: Option<DetectorStatusDto>,
    /// Latest real-time rate snapshot, if received.
    pub real_time: Option<DetectorRealTimeDto>,
    /// Rolling CPS history buffer (`None` for non-finite samples).
    pub cps_history: Vec<Option<f64>>,
    /// Rolling dose-rate history buffer in µSv/h (`None` for non-finite samples).
    pub dr_history: Vec<Option<f64>>,
}

/// Normalized GPS location fix shared with the frontend map and status views.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsFixDto {
    /// WGS84 latitude in decimal degrees.
    pub latitude: Option<f64>,
    /// WGS84 longitude in decimal degrees.
    pub longitude: Option<f64>,
    /// Altitude in meters, if available.
    pub altitude: Option<f64>,
    /// Ground speed in meters per second, if available.
    pub speed: Option<f64>,
    /// Course over ground in degrees clockwise from true north, if available.
    pub course: Option<f64>,
    /// NMEA/provider fix quality code (e.g. `3` for 3D fix).
    pub fix_type: u32,
    /// Whether the fix has valid coordinates.
    pub valid: bool,
    /// Nominal update rate in Hz.
    pub update_rate: f64,
    /// Human-readable source label (e.g. `"Android (gps)"`).
    pub source: String,
    /// Fix timestamp in whole seconds since the Unix epoch.
    pub timestamp: u64,
}

/// Aggregate GPS connection state included in [`BootstrapSnapshotDto`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsStatusDto {
    /// Whether any GPS source (Android, serial, or mock) is connected.
    pub connected: bool,
    /// Whether the Android `LocationManager` polling path is active.
    pub android_gps_active: bool,
    /// Most recent GPS fix, if one has been received.
    pub latest_fix: Option<GpsFixDto>,
}

/// Nuclear decay photon/particle emission line attached to a nuclide or ROI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmissionDto {
    /// Parent nuclide name (e.g. `"Cs-137"`), if known.
    pub parent_nuclide: Option<String>,
    /// Emission energy in keV.
    pub energy_kev: Option<f64>,
    /// Emission probability in percent (`0..=100`).
    pub intensity_percent: Option<f64>,
    /// Emission kind debug label (e.g. `"Gamma"`, `"XRay"`).
    pub emission_type: Option<String>,
    /// Origin classification (`"Annihilation"` or `"NuclearDecay"`).
    pub origin: Option<String>,
}

/// Fitted peak parameters, count statistics, and goodness-of-fit diagnostics for a 1D ROI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiFitDto {
    /// Lower ROI bound in keV (or channels if uncalibrated).
    pub lower: f64,
    /// Upper ROI bound in keV (or channels if uncalibrated).
    pub upper: f64,
    /// Lower extended fit-region bound in keV (or channels), if available.
    pub region_lower: Option<f64>,
    /// Upper extended fit-region bound in keV (or channels), if available.
    pub region_upper: Option<f64>,
    /// Fitted peak amplitude in counts (or CPS).
    pub amplitude: Option<f64>,
    /// 1-sigma uncertainty on [`Self::amplitude`].
    pub amplitude_err: Option<f64>,
    /// Fitted peak centroid in keV (or channels).
    pub mu: Option<f64>,
    /// 1-sigma uncertainty on [`Self::mu`].
    pub mu_err: Option<f64>,
    /// Fitted Gaussian standard deviation in keV (or channels).
    pub sigma: Option<f64>,
    /// 1-sigma uncertainty on [`Self::sigma`].
    pub sigma_err: Option<f64>,
    /// Full width at half maximum in keV (or channels).
    pub fwhm: Option<f64>,
    /// 1-sigma uncertainty on [`Self::fwhm`].
    pub fwhm_err: Option<f64>,
    /// Gross integrated counts (or CPS) within the ROI.
    pub gross_counts: Option<f64>,
    /// 1-sigma uncertainty on [`Self::gross_counts`].
    pub gross_counts_err: Option<f64>,
    /// Estimated continuum background counts (or CPS) under the peak.
    pub bkg_counts: Option<f64>,
    /// 1-sigma uncertainty on [`Self::bkg_counts`].
    pub bkg_counts_err: Option<f64>,
    /// Net peak counts (or CPS), `gross - background`.
    pub net_counts: Option<f64>,
    /// 1-sigma uncertainty on [`Self::net_counts`].
    pub net_counts_err: Option<f64>,
    /// Analytical integrated Gaussian peak area.
    pub peak_area: Option<f64>,
    /// 1-sigma uncertainty on [`Self::peak_area`].
    pub peak_area_err: Option<f64>,
    /// Reduced chi-squared (`chi2 / dof`) goodness-of-fit statistic.
    #[serde(default)]
    pub reduced_chisq: Option<f64>,
    /// Upper-tail chi-squared p-value.
    #[serde(default)]
    pub p_value: Option<f64>,
    /// Degrees of freedom in the fit.
    #[serde(default)]
    pub dof: usize,
    /// Durbin-Watson residual autocorrelation statistic.
    #[serde(default)]
    pub durbin_watson: Option<f64>,
    /// Wald-Wolfowitz runs-test p-value on fit residuals.
    #[serde(default)]
    pub runs_p_value: Option<f64>,
    /// Exact peak apex (mode) in keV (or channels).
    #[serde(default)]
    pub mode: Option<f64>,
    /// 1-sigma uncertainty on [`Self::mode`].
    #[serde(default)]
    pub mode_err: Option<f64>,
    /// Number of outer solver iterations performed.
    #[serde(default)]
    pub iterations: Option<usize>,
}

/// 1D spectrum region of interest (ROI) configuration and optional fit result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiDto {
    /// Unique immutable ROI identifier tag.
    pub tag: String,
    /// User-editable display label.
    pub alias: String,
    /// Name of the spectrum this ROI instance was evaluated against.
    pub spectrum: String,
    /// Optional owning spectrum name in tabbed-spectrum mode.
    pub owner_spectrum: Option<String>,
    /// Lower ROI bound in keV (or channels).
    pub x_low: f64,
    /// Upper ROI bound in keV (or channels).
    pub x_high: f64,
    /// Lower continuum-estimation region bound in keV (or channels).
    pub region_low: f64,
    /// Upper continuum-estimation region bound in keV (or channels).
    pub region_high: f64,
    /// Peak fit model debug label (`"Gaussian"`, `"SkewedGaussian"`, `"None"`).
    pub fit_type: String,
    /// Continuum background model debug label (`"Linear"`, `"Quadratic"`, `"Stepped"`, `"None"`).
    pub bkg_type: String,
    /// Number of edge channels used to estimate the continuum background.
    pub bkg_est_channels: i32,
    /// Raw summed counts (or CPS) inside `[x_low, x_high]`.
    pub roi_counts: f64,
    /// Live time in seconds of the evaluated spectrum.
    pub live_time: f64,
    /// Whether overlapping ROIs are merged into a multi-peak fit group.
    pub merge: bool,
    /// Whether the user can drag ROI bounds interactively.
    pub movable: bool,
    /// Least-squares weighting mode identifier string.
    pub weighting: String,
    /// Whether this ROI is currently selected in the UI.
    pub selected: bool,
    /// Number of ROIs in this ROI's merged fit group (`1` when unmerged).
    pub group_size: usize,
    /// Display color in `#rrggbb` hex format.
    pub color: String,
    /// Matched nuclide emission line, if assigned.
    pub emission: Option<EmissionDto>,
    /// Evaluated peak fit result, if fitting succeeded.
    pub fit: Option<RoiFitDto>,
}

/// Evaluated composite fit polyline for one merged ROI group on a spectrum.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitGroupCurveDto {
    /// Spectrum name this curve belongs to.
    pub spectrum: String,
    /// Lower x-bound of the evaluated polyline in keV (or channels).
    pub x_min: f64,
    /// Upper x-bound of the evaluated polyline in keV (or channels).
    pub x_max: f64,
    /// Sampled x coordinates in keV (or channels).
    pub x: Vec<f64>,
    /// Total fitted model (sum of Gaussians + continuum) evaluated at [`Self::x`].
    pub gaussian_y: Vec<f64>,
    /// Continuum background component evaluated at [`Self::x`], if present.
    pub background_y: Option<Vec<f64>>,
}

/// Non-channel metadata, ROIs, and fit curves for a loaded 1D spectrum.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumMetadataDto {
    /// Unique spectrum name in `SpectrumManager`.
    pub name: String,
    /// Number of MCA channels.
    pub channels: usize,
    /// User remark or description.
    pub remark: String,
    /// Associated live detector name, if backed by a hardware device.
    pub connection: Option<String>,
    /// Attached unique instrument name, if any.
    pub instrument_name: Option<String>,
    /// Attached instrument model name, if any.
    pub instrument_model: Option<String>,
    /// Attached instrument serial or unique identifier, if any.
    pub instrument_id: Option<String>,
    /// Whether foreground channel data is present.
    pub has_foreground: bool,
    /// Whether background channel data is attached.
    pub has_background: bool,
    /// Foreground live time in seconds.
    pub live_time: f64,
    /// Foreground real time in seconds.
    pub real_time: f64,
    /// Foreground total integrated counts.
    pub total_counts: u64,
    /// Background live time in seconds (0 when no background is attached).
    pub bg_live_time: f64,
    /// Background total integrated counts (0 when no background is attached).
    pub bg_total_counts: u64,
    /// Whether the x-axis is energy-calibrated in keV.
    pub calibrated: bool,
    /// Energy calibration polynomial coefficients in descending order `[a_n, ..., a_0]`.
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Whether this spectrum is visible in the main plot.
    pub show_in_plot: bool,
    /// Foreground trace color in `#rrggbb` hex format.
    pub color_foreground: String,
    /// Background trace color in `#rrggbb` hex format.
    pub color_background: String,
    /// Minimum x-axis value in keV (or channels).
    pub x_min: f64,
    /// Maximum x-axis value in keV (or channels).
    pub x_max: f64,
    /// Evaluated ROIs for this spectrum.
    pub rois: Vec<RoiDto>,
    /// Evaluated composite fit curves for this spectrum's ROI groups.
    pub fit_curves: Vec<FitGroupCurveDto>,
}

/// Complete snapshot of all loaded spectra, global ROIs, display toggles, and tracked nuclides.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectraSnapshotDto {
    /// Metadata for all loaded spectra sorted by name.
    pub spectra: Vec<SpectrumMetadataDto>,
    /// Global ROI registry entries sorted by lower bound.
    pub rois: Vec<RoiDto>,
    /// Tag of the currently selected ROI, if any.
    pub selected_roi: Option<String>,
    /// Whether ROI and spectrum views normalize counts by live time (CPS).
    pub is_cps: bool,
    /// Whether background subtraction is enabled for ROI fitting.
    pub is_bkg_sub: bool,
    /// Whether tabbed single-spectrum view mode is active.
    pub tabbed_spectrum_view: bool,
    /// Nuclides currently toggled for emission-line overlay display.
    pub tracked_nuclides: Vec<TrackedNuclideDto>,
}

/// Nuclide emission-line overlay entry displayed on the spectrum plot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedNuclideDto {
    /// Nuclide name (e.g. `"Cs-137"`).
    pub name: String,
    /// Overlay line color in `#rrggbb` hex format.
    pub color: String,
    /// Photon/particle emissions for this nuclide.
    pub emissions: Vec<EmissionDto>,
}

/// Energy ROI defined on a 2D spectrogram waterfall.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrogramRoiDto {
    /// Unique spectrogram ROI identifier tag.
    pub tag: String,
    /// User-editable display label.
    pub alias: String,
    /// Lower energy bound in keV (or channels).
    pub x_low: f64,
    /// Upper energy bound in keV (or channels).
    pub x_high: f64,
    /// Whether the ROI bounds can be dragged interactively.
    pub movable: bool,
    /// Optional matched nuclide emission line.
    pub emission: Option<EmissionDto>,
}

/// Summary metadata for an active or loaded 2D spectrogram.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrogramSummaryDto {
    /// SQLite spectrogram database stem name.
    pub db_name: String,
    /// Instrument/detector name that recorded the spectrogram.
    pub instrument: String,
    /// Current `SpectrogramState` debug label.
    pub status: String,
    /// Whether spectrogram acquisition is paused.
    pub paused: bool,
    /// Number of waterfall rows currently buffered in memory.
    pub n_rows: usize,
    /// Number of energy channels per waterfall row (after concatenation).
    pub channels: usize,
    /// Channel rebinning factor (`1`, `2`, `4`, or `8`).
    pub concat: usize,
    /// Row integration interval in seconds.
    pub save_interval: f64,
    /// Start timestamp in seconds since the Unix epoch.
    pub start_date: f64,
    /// Total elapsed duration in seconds.
    pub duration: f64,
    /// Estimated total accumulated dose in sieverts (Sv).
    pub total_dose_sv: f64,
    /// Energy calibration polynomial coefficients in descending order.
    pub calibration_coefficients: Vec<f64>,
}

/// Resolved CSS color tokens for the active UI theme and plot palette.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeTokensDto {
    /// Internal theme identifier (e.g. `"catppuccin-mocha"`).
    pub name: String,
    /// Human-readable theme display name.
    pub display_name: String,
    /// Theme polarity (`"light"` or `"dark"`).
    pub variant: String,
    /// Monotonic theme revision counter incremented on each theme change.
    pub version: u64,
    /// Active series color rotator scheme name.
    pub color_scheme: String,
    /// Primary application background hex color.
    pub background: String,
    /// Card/panel surface hex color.
    pub surface: String,
    /// Elevated surface hex color.
    pub surface_raised: String,
    /// Primary foreground text hex color.
    pub text: String,
    /// Secondary/muted text hex color.
    pub text_muted: String,
    /// Primary interactive accent hex color.
    pub accent: String,
    /// Accent hover/pressed hex color.
    pub accent_hover: String,
    /// Hairline border hex color.
    pub border: String,
    /// Error status hex color.
    pub error: String,
    /// Warning status hex color.
    pub warning: String,
    /// Success status hex color.
    pub success: String,
    /// Plot canvas background hex color.
    pub plot_background: String,
    /// Plot gridline hex color.
    pub plot_grid: String,
    /// Plot axis and tick hex color.
    pub plot_axis: String,
    /// Ordered palette of hex colors for spectrum/ROI traces.
    pub plot_series: Vec<String>,
}

/// Serialized JSON representation of all `luracs_core::settings::Settings` categories.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    /// Theme and color rotator settings.
    pub theme: Value,
    /// Spectrum and spectrogram plotting settings.
    pub plotting: Value,
    /// File import behavior settings.
    pub importing: Value,
    /// BLE/USB device scanning settings.
    pub scanning: Value,
    /// GPS source and logging settings.
    pub gps: Value,
    /// Peak-fitting optimizer settings.
    pub optimizer: Value,
    /// Real-time rate display settings.
    pub real_time: Value,
    /// Spectrogram history and save-interval settings.
    pub spectrogram: Value,
    /// Logging verbosity settings.
    pub logging: Value,
    /// Saved device connection settings.
    pub connections: Value,
    /// Mobile workspace layout placeholder object.
    pub workspace: Value,
    /// Session persistence settings.
    pub session: Value,
}

/// Full Tier-2 initial state payload returned by [`crate::commands::stream::get_bootstrap_snapshot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapSnapshotDto {
    /// Mobile app semantic version.
    pub version: String,
    /// Target OS identifier (`"android"`, `"linux"`, etc.).
    pub platform: String,
    /// All currently attached detectors and their cached telemetry.
    pub detectors: Vec<DetectorSummaryDto>,
    /// Whether any detector or spectrogram is currently acquiring.
    pub acquiring: bool,
    /// Current GPS connection status and latest fix.
    pub gps: GpsStatusDto,
    /// Loaded 1D spectra, ROIs, fit curves, and tracked nuclides.
    pub spectra_snapshot: SpectraSnapshotDto,
    /// Active/loaded 2D spectrogram summaries.
    pub spectrograms: Vec<SpectrogramSummaryDto>,
    /// Active 2D spectrogram ROIs.
    pub spectrogram_rois: Vec<SpectrogramRoiDto>,
    /// Active UI theme color tokens.
    pub theme: ThemeTokensDto,
    /// Current serialized application settings.
    pub settings: SettingsDto,
}

/// Single geotagged radiation measurement point in a live spectrogram map buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappingPointDto {
    /// Sample timestamp in seconds since the Unix epoch.
    pub timestamp: f64,
    /// WGS84 latitude in decimal degrees, if GPS fix was valid.
    pub latitude: Option<f64>,
    /// WGS84 longitude in decimal degrees, if GPS fix was valid.
    pub longitude: Option<f64>,
    /// Count rate in CPS, if available.
    pub count_rate: Option<f64>,
    /// Dose rate in µSv/h, if available.
    pub dose_rate: Option<f64>,
    /// Per-ROI integrated counts keyed by spectrogram ROI tag.
    pub roi_counts: HashMap<String, Option<f64>>,
}

/// Snapshot of geotagged survey points associated with a spectrogram logger.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappingBufferDto {
    /// Spectrogram database/logger name.
    pub logger_name: String,
    /// Chronologically ordered mapping points.
    pub points: Vec<MappingPointDto>,
}

/// Tagged union of Tier-2 domain and platform events pushed inside [`CoreEventBatchDto`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CoreEventDto {
    /// A new detector runner was registered in `RunManager`.
    #[serde(rename_all = "camelCase")]
    DeviceWrapped {
        /// Detector name.
        name: String,
    },
    /// A detector transitioned to a new connection/lifecycle state.
    #[serde(rename_all = "camelCase")]
    DeviceStateUpdated {
        /// Detector name.
        name: String,
        /// New `DeviceState` debug label.
        state: String,
    },
    /// A detector completed its handshake and is connected.
    #[serde(rename_all = "camelCase")]
    DeviceConnected {
        /// Detector name.
        name: String,
    },
    /// A detector was disconnected and removed from `RunManager`.
    #[serde(rename_all = "camelCase")]
    DeviceRemoved {
        /// Detector name.
        name: String,
    },
    /// A detector reported a runtime or transport error.
    #[serde(rename_all = "camelCase")]
    DeviceError {
        /// Detector name.
        name: String,
        /// Human-readable error description.
        error: String,
    },
    /// A detector emitted a new real-time CPS/dose-rate reading.
    #[serde(rename_all = "camelCase")]
    RealTimeUpdated {
        /// Detector name.
        name: String,
        /// Updated real-time rate telemetry.
        data: DetectorRealTimeDto,
    },
    /// A detector emitted a new hardware status reading.
    #[serde(rename_all = "camelCase")]
    StatusUpdated {
        /// Detector name.
        name: String,
        /// Updated hardware status telemetry.
        data: DetectorStatusDto,
    },
    /// A detector's rolling CPS and dose-rate history buffers updated.
    #[serde(rename_all = "camelCase")]
    RealTimeBuffersUpdated {
        /// Detector name.
        name: String,
        /// Rolling CPS samples.
        cps: Vec<Option<f64>>,
        /// Rolling dose-rate samples in µSv/h.
        dr: Vec<Option<f64>>,
    },
    /// External/serial/mock GPS connection state changed.
    #[serde(rename_all = "camelCase")]
    GpsConnection {
        /// Whether a GPS source is currently connected.
        connected: bool,
    },
    /// A new primary GPS fix arrived.
    #[serde(rename_all = "camelCase")]
    GpsUpdated {
        /// Updated GPS fix.
        fix: GpsFixDto,
    },
    /// A detector with an onboard GPS receiver reported a fix.
    #[serde(rename_all = "camelCase")]
    DeviceGpsUpdated {
        /// Detector name.
        name: String,
        /// Detector-reported GPS fix.
        fix: GpsFixDto,
    },
    /// A GPS source reported an error.
    #[serde(rename_all = "camelCase")]
    GpsError {
        /// Error title.
        title: String,
        /// Error details.
        message: String,
    },
    /// A BLE scan discovered one or more peripherals.
    #[serde(rename_all = "camelCase")]
    BluetoothFound {
        /// Discovered BLE devices.
        devices: Vec<BleDiscoveredDeviceDto>,
    },
    /// Bluetooth scanning or transport reported an error.
    #[serde(rename_all = "camelCase")]
    BluetoothError {
        /// Human-readable Bluetooth error message.
        message: String,
    },
    /// A new 1D spectrum was added to `SpectrumManager`.
    #[serde(rename_all = "camelCase")]
    SpectrumCreated {
        /// Spectrum name.
        name: String,
    },
    /// An existing 1D spectrum's channels or metadata changed.
    #[serde(rename_all = "camelCase")]
    SpectrumUpdated {
        /// Spectrum name.
        name: String,
    },
    /// A 1D spectrum was removed from `SpectrumManager`.
    #[serde(rename_all = "camelCase")]
    SpectrumRemoved {
        /// Removed spectrum name.
        name: String,
    },
    /// A 1D spectrum was renamed.
    #[serde(rename_all = "camelCase")]
    SpectrumRenamed {
        /// Previous spectrum name.
        old_name: String,
        /// New spectrum name.
        new_name: String,
    },
    /// The background spectrum was cleared from a 1D spectrum.
    #[serde(rename_all = "camelCase")]
    BackgroundRemoved {
        /// Spectrum name.
        name: String,
    },
    /// A spectrum's plot visibility toggle changed.
    #[serde(rename_all = "camelCase")]
    VisibilityChanged {
        /// Spectrum name.
        name: String,
        /// Whether the spectrum is now visible.
        visible: bool,
    },
    /// A spectrum's foreground or background plot color changed.
    #[serde(rename_all = "camelCase")]
    ColorUpdated {
        /// Spectrum name.
        name: String,
    },
    /// A new 1D ROI was created.
    #[serde(rename_all = "camelCase")]
    RoiCreated {
        /// ROI identifier tag.
        tag: String,
    },
    /// A 1D ROI was refitted or updated on `spectrum`.
    #[serde(rename_all = "camelCase")]
    RoiUpdated {
        /// ROI identifier tag.
        tag: String,
        /// Spectrum name where the ROI was evaluated.
        spectrum: String,
        /// Updated ROI payload including fit results.
        roi: Box<RoiDto>,
    },
    /// A 1D ROI was deleted.
    #[serde(rename_all = "camelCase")]
    RoiDeleted {
        /// Deleted ROI identifier tag.
        tag: String,
    },
    /// Global ROI CPS normalization mode changed.
    #[serde(rename_all = "camelCase")]
    RoiCpsChanged {
        /// Whether CPS mode is now enabled.
        is_cps: bool,
    },
    /// Global ROI background-subtraction mode changed.
    #[serde(rename_all = "camelCase")]
    RoiBkgSubChanged {
        /// Whether background subtraction is now enabled.
        is_bkg_sub: bool,
    },
    /// Composite ROI fit polylines were recomputed for `spectrum`.
    #[serde(rename_all = "camelCase")]
    SpectrumFitCurvesUpdated {
        /// Spectrum name.
        spectrum: String,
        /// Updated composite fit-group polylines.
        fit_curves: Vec<FitGroupCurveDto>,
    },
    /// A new 2D spectrogram started logging.
    #[serde(rename_all = "camelCase")]
    SpectrogramStarted {
        /// Spectrogram database name.
        name: String,
    },
    /// A 2D spectrogram was closed.
    #[serde(rename_all = "camelCase")]
    SpectrogramClosed {
        /// Spectrogram database name.
        name: String,
    },
    /// The in-memory spectrogram history deque length was resized.
    #[serde(rename_all = "camelCase")]
    SpectrogramDequeResized,
    /// A 2D spectrogram summary updated with new rows or state.
    #[serde(rename_all = "camelCase")]
    SpectrogramUpdated {
        /// Updated spectrogram summary.
        summary: SpectrogramSummaryDto,
    },
    /// A 2D spectrogram ROI was added.
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiAdded {
        /// Added spectrogram ROI.
        roi: SpectrogramRoiDto,
    },
    /// A 2D spectrogram ROI was updated.
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiUpdated {
        /// Updated spectrogram ROI.
        roi: SpectrogramRoiDto,
    },
    /// A 2D spectrogram ROI was removed.
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiRemoved {
        /// Removed spectrogram ROI.
        roi: SpectrogramRoiDto,
    },
    /// Per-row integrated counts updated for all ROIs on a spectrogram logger.
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiCountsUpdated {
        /// Spectrogram database/logger name.
        logger_name: String,
        /// Map from ROI tag to per-row count series.
        counts: HashMap<String, Vec<Option<f64>>>,
    },
    /// Geotagged mapping buffer updated for a spectrogram logger.
    #[serde(rename_all = "camelCase")]
    MapBufferUpdated {
        /// Updated mapping buffer snapshot.
        buffer: MappingBufferDto,
    },
    /// A local data-library index refreshed on disk.
    #[serde(rename_all = "camelCase")]
    LibraryIndexUpdated {
        /// Library category identifier (e.g. `"spectrum"`, `"spectrogram"`, `"roi"`, `"instrument"`).
        kind: String,
    },
    /// Informational I/O status toast message.
    #[serde(rename_all = "camelCase")]
    IoStatus {
        /// Human-readable status message.
        message: String,
    },
    /// I/O error notification.
    #[serde(rename_all = "camelCase")]
    IoError {
        /// Error title.
        title: String,
        /// Error details.
        message: String,
    },
    /// Active UI theme changed.
    #[serde(rename_all = "camelCase")]
    ThemeChanged {
        /// Resolved tokens for the new theme.
        theme: Box<ThemeTokensDto>,
    },
    /// Nuclide emission-line overlay tracking state changed.
    #[serde(rename_all = "camelCase")]
    NuclideTrackingChanged {
        /// Nuclide name (e.g. `"Cs-137"`).
        nuclide: String,
        /// Whether the overlay is shown.
        show: bool,
        /// Overlay hex color.
        color: String,
    },
    /// A single settings field was updated.
    #[serde(rename_all = "camelCase")]
    SettingsChanged {
        /// Settings category name.
        category: String,
        /// Settings field name.
        field: String,
    },
    /// An Android USB device was attached or detached.
    #[serde(rename_all = "camelCase")]
    UsbAttachmentChanged {
        /// USB attach/detach event payload.
        event: UsbAttachmentEvent,
    },
    /// One or more external files were opened via Android `ACTION_VIEW`/`ACTION_SEND` intents.
    #[serde(rename_all = "camelCase")]
    ExternalFilesOpened {
        /// Staged local copies of the opened files.
        files: Vec<ImportedSafFile>,
    },
    /// Aggregate acquisition state across all detectors and spectrograms changed.
    #[serde(rename_all = "camelCase")]
    AcquisitionStateChanged {
        /// `true` if at least one detector or spectrogram is acquiring.
        acquiring: bool,
    },
}

/// Coalesced batch of [`CoreEventDto`] emitted on each 20 Hz backend tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreEventBatchDto {
    /// Monotonically increasing tick sequence number.
    pub tick_seq: u64,
    /// Wall-clock timestamp in milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// Ordered events produced during this tick.
    pub events: Vec<CoreEventDto>,
}

/// Discovered BLE peripheral entry returned from a Bluetooth scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleDiscoveredDeviceDto {
    /// Advertised peripheral name, if available.
    pub name: Option<String>,
    /// Bluetooth MAC address.
    pub address: String,
    /// Received signal strength in dBm, if reported.
    pub rssi: Option<i16>,
}

/// Request payload for [`crate::commands::devices::connect_ble_device`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectBleRequestDto {
    /// Optional advertised device name.
    pub name: Option<String>,
    /// Bluetooth MAC address.
    pub address: String,
    /// Optional detector kind override (`"auto"`, `"radiacode"`, `"raysid"`).
    pub kind: Option<String>,
}

/// Request payload for [`crate::commands::devices::connect_usb_device`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectUsbRequestDto {
    /// USB Vendor ID (VID).
    pub vendor_id: u16,
    /// USB Product ID (PID).
    pub product_id: u16,
    /// Optional USB serial string.
    pub serial: Option<String>,
    /// Optional Android USB node path (e.g. `"/dev/bus/usb/001/002"`).
    pub device_name: Option<String>,
    /// Optional USB product descriptor string.
    pub product_name: Option<String>,
    /// Optional detector kind override (`"auto"`, `"radiacode"`, `"digibase"`, `"digibase-rh"`, `"digidart"`, `"detective-x"`).
    pub kind: Option<String>,
    /// Whether to subscribe to the USB detector's onboard GPS stream (supported on Detective X).
    #[serde(default)]
    pub use_gps: bool,
}

/// Request payload for [`crate::commands::devices::connect_network_device`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectNetworkRequestDto {
    /// Hostname or IP address (with optional port).
    pub address: String,
    /// Optional detector kind override (`"detectivex"`, `"identifinder400"`, `"digibase-e"`).
    pub kind: Option<String>,
    /// Whether to subscribe to the networked detector's onboard GPS stream.
    #[serde(default)]
    pub use_gps: bool,
}

/// Ethernet `digiBASE-E` unit discovered on the local network via UDP broadcast.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredDigiBaseEDto {
    /// IP address string from which the unit responded.
    pub ip: String,
    /// TCP port for `MMCmd` connections (typically `41598`).
    pub tcp_port: u16,
    /// Ready-to-connect `ip:port` (or `[ipv6]:port`) address string.
    pub address: String,
    /// Advertised device name (e.g. `"DIGIBASEE"`).
    pub name: String,
    /// Colon-separated lowercase IEEE MAC address.
    pub mac_address: String,
}

/// Tagged hardware control command sent via [`crate::commands::devices::send_device_command`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum DeviceCommandRequestDto {
    /// Starts spectrum and rate acquisition.
    StartAcquisition,
    /// Stops spectrum and rate acquisition.
    StopAcquisition,
    /// Clears the detector's accumulated spectrum.
    ResetSpectrum,
    /// Writes energy calibration polynomial coefficients to the device.
    #[serde(rename_all = "camelCase")]
    SetCalibration {
        /// Calibration coefficients in descending polynomial order.
        coefficients: Vec<f64>,
    },
    /// Enables or disables the detector high-voltage supply.
    #[serde(rename_all = "camelCase")]
    SetHvEnabled {
        /// `true` to enable HV, `false` to disable.
        enabled: bool,
    },
    /// Sets the target high-voltage bias in volts.
    #[serde(rename_all = "camelCase")]
    SetHv {
        /// Target bias voltage in volts (V).
        volts: f64,
    },
    /// Sets the lower-level discriminator (LLD) threshold.
    #[serde(rename_all = "camelCase")]
    SetLld {
        /// LLD threshold value.
        value: f64,
    },
    /// Sets the upper-level discriminator (ULD) threshold.
    #[serde(rename_all = "camelCase")]
    SetUld {
        /// ULD threshold value.
        value: f64,
    },
    /// Sets the fine amplifier gain multiplier.
    #[serde(rename_all = "camelCase")]
    SetFineGain {
        /// Fine gain value.
        value: f64,
    },
}

/// Schema metadata describing the control type and bounds of a dynamic device setting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DeviceSettingKindDto {
    /// Boolean toggle setting.
    Bool,
    /// Bounded floating-point numeric setting.
    Float {
        /// Minimum allowed value.
        min: f64,
        /// Maximum allowed value.
        max: f64,
        /// UI increment step.
        step: f64,
        /// Physical unit label (e.g. `"V"`, `"keV"`).
        unit: String,
    },
    /// Bounded integer setting.
    Int {
        /// Minimum allowed value.
        min: i64,
        /// Maximum allowed value.
        max: i64,
        /// Physical unit label.
        unit: String,
    },
    /// Discrete string selection from fixed options.
    Choice {
        /// Allowed option strings.
        options: Vec<String>,
    },
    /// Polynomial energy calibration coefficient vector.
    CalibrationPoly {
        /// Polynomial degree (e.g. `2` for quadratic).
        degree: usize,
    },
    /// One-shot hardware trigger action (e.g. locator beep, reset accumulated dose, power off).
    Action,
}

/// Tagged runtime value for a dynamic device setting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum DeviceSettingValueDto {
    /// Boolean setting value.
    Bool(bool),
    /// Floating-point setting value.
    Float(f64),
    /// Integer setting value.
    Int(i64),
    /// Selected option label.
    Choice(String),
    /// Polynomial calibration coefficients.
    CalibrationPoly(Vec<f64>),
    /// Trigger payload for [`DeviceSettingKindDto::Action`].
    Action,
}

/// Descriptor for a single device-exposed setting in [`DeviceSettingsSnapshotDto`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingDescriptorDto {
    /// Stable setting identifier used when writing updates.
    pub id: String,
    /// UI section/group heading.
    pub group: String,
    /// Human-readable control label.
    pub label: String,
    /// Value type, range, and units.
    pub kind: DeviceSettingKindDto,
    /// Default value reported by the device driver.
    pub default_value: DeviceSettingValueDto,
    /// Whether changes apply immediately without an explicit Apply button click.
    pub live_apply: bool,
}

/// Result of the most recent [`crate::commands::devices::set_device_setting`] write.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingFeedbackDto {
    /// Monotonic feedback revision counter so UIs distinguish new write results from prior ones.
    pub version: u64,
    /// Setting identifier that was written.
    pub id: String,
    /// Whether the device accepted the setting.
    pub ok: bool,
    /// Error message if `ok` is `false`.
    pub error: Option<String>,
}

/// Full dynamic settings schema, current values, and write feedback for one detector.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingsSnapshotDto {
    /// Detector name.
    pub device: String,
    /// Detector hardware model.
    pub model: String,
    /// Monotonic settings revision counter.
    pub version: u64,
    /// Ordered setting descriptors.
    pub schema: Vec<DeviceSettingDescriptorDto>,
    /// Current setting values keyed by setting ID.
    pub values: HashMap<String, DeviceSettingValueDto>,
    /// Outcome of the most recent setting write, if any.
    pub last_feedback: Option<DeviceSettingFeedbackDto>,
}

/// Delivery mechanism for exported files on mobile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportModeDto {
    /// Save a single file via Android Storage Access Framework (`ACTION_CREATE_DOCUMENT`).
    Saf,
    /// Share one or more files via the Android system share sheet (`FileProvider`).
    Share,
}

/// Supported file formats for exporting an active 1D spectrum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrumExportFormatDto {
    /// ANSI N42.42 XML spectrum file.
    N42,
    /// Ortec ASCII `.Spe` spectrum file.
    Spe,
    /// Comma-separated values table.
    Csv,
    /// Microsoft Excel `.xlsx` workbook.
    Xlsx,
}

/// Result returned by file-export commands after SAF save or Share Sheet handoff.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResultDto {
    /// Actual delivery mode used (`Share` may be used as fallback for multi-file exports).
    pub mode: ExportModeDto,
    /// Basenames of the exported files.
    pub file_names: Vec<String>,
    /// SAF destination metadata when `mode` is [`ExportModeDto::Saf`].
    pub saved: Option<SavedFileResult>,
    /// Whether the Android share sheet was launched when `mode` is [`ExportModeDto::Share`].
    pub shared: bool,
}

/// Single gamma-ray interaction feature line (photopeak, backscatter, Compton edge, escape peaks).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakFeatureLineDto {
    /// Feature display name (e.g. `"Compton Edge"`).
    pub label: String,
    /// Feature energy in keV, or `None` if below the pair-production threshold.
    pub energy_kev: Option<f64>,
    /// Default overlay color in `#rrggbb` hex format.
    pub default_color: String,
}

/// Collection of gamma-ray interaction features computed for an input photopeak energy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakFeaturesDto {
    /// Clamped input photopeak energy in keV.
    pub input_energy_kev: f64,
    /// Computed backscatter, Compton edge, photopeak, and escape peak lines.
    pub features: Vec<PeakFeatureLineDto>,
}

/// Request payload for [`crate::commands::spectra::add_roi`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddRoiRequestDto {
    /// Lower ROI bound in keV (or channels).
    pub x_low: f64,
    /// Upper ROI bound in keV (or channels).
    pub x_high: f64,
    /// Optional user-facing label.
    pub alias: Option<String>,
    /// Optional owning spectrum name in tabbed-spectrum mode.
    pub owner_spectrum: Option<String>,
    /// Optional peak fit model (`"gaussian"`, `"skewed"`, `"none"`).
    pub fit_type: Option<String>,
    /// Optional continuum model (`"linear"`, `"quadratic"`, `"stepped"`, `"none"`).
    pub bkg_type: Option<String>,
    /// Optional number of edge channels for continuum estimation.
    pub bkg_est_channels: Option<usize>,
    /// Optional flag controlling overlap merging.
    pub merge: Option<bool>,
    /// Optional flag controlling interactive dragging.
    pub movable: Option<bool>,
    /// Optional least-squares weighting mode name.
    pub weighting: Option<String>,
    /// Whether to select the newly created ROI immediately (defaults to `true`).
    #[serde(default = "default_true")]
    pub select: bool,
    /// Whether to fit the newly created ROI immediately (defaults to `true`).
    #[serde(default = "default_true")]
    pub fit: bool,
}

const fn default_true() -> bool {
    true
}

/// Partial update payload for [`crate::commands::spectra::update_roi_settings`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiSettingsPatchDto {
    /// Updated display alias.
    pub alias: Option<String>,
    /// Updated peak fit model string.
    pub fit_type: Option<String>,
    /// Updated continuum background model string.
    pub bkg_type: Option<String>,
    /// Updated continuum estimation channel count.
    pub bkg_est_channels: Option<usize>,
    /// Updated overlap-merging flag.
    pub merge: Option<bool>,
    /// Updated interactive-drag flag.
    pub movable: Option<bool>,
    /// Updated least-squares weighting mode string.
    pub weighting: Option<String>,
    /// Optional nuclide name to attach as the ROI's matched emission.
    pub emission_nuclide: Option<String>,
    /// Optional target emission energy in keV when disambiguating lines of `emission_nuclide`.
    pub emission_energy_kev: Option<f64>,
    /// When `true`, clears any emission currently attached to the ROI.
    #[serde(default)]
    pub clear_emission: bool,
}

/// Compact nuclide catalog entry returned by [`crate::commands::spectra::list_nuclides_and_chains`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclideSummaryDto {
    /// Canonical nuclide identifier (e.g. `"Cs-137"`).
    pub id: String,
    /// Display name shown in lists.
    pub display_name: String,
    /// Chemical element symbol (e.g. `"Cs"`).
    pub symbol: String,
    /// Atomic number (Z).
    pub atomic_number: u32,
    /// Mass number (A).
    pub mass_number: u32,
    /// Half-life in seconds, or `None` if stable/infinite.
    pub half_life_s: Option<f64>,
    /// Human-readable formatted half-life string.
    pub half_life_display: String,
    /// Total number of cataloged decay emissions.
    pub emission_count: usize,
    /// Whether the nuclide is currently tracked as a plot overlay.
    pub tracked: bool,
    /// Overlay hex color when [`Self::tracked`] is `true`.
    pub color: Option<String>,
    /// English element name (e.g. `"Cesium"`).
    #[serde(default)]
    pub element_name: String,
    /// Evaluated nuclear data library source label.
    #[serde(default)]
    pub source: String,
    /// Whether the nuclide has gamma emissions.
    #[serde(default)]
    pub has_gamma: bool,
    /// Whether the nuclide has X-ray emissions.
    #[serde(default)]
    pub has_xray: bool,
    /// Whether the nuclide has alpha emissions.
    #[serde(default)]
    pub has_alpha: bool,
    /// Whether the nuclide has beta-minus or beta-plus emissions.
    #[serde(default)]
    pub has_beta: bool,
    /// Whether the nuclide has any photon emissions.
    #[serde(default)]
    pub has_photons: bool,
    /// Up to 6 strongest photon energies in keV (intensity >= 0.5%).
    #[serde(default)]
    pub top_photon_energies_kev: Vec<f64>,
}

/// Named radioactive decay chain and its member nuclide names.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecayChainDto {
    /// Chain display name (e.g. `"Th-232 -- Chain"`).
    pub name: String,
    /// Canonical nuclide names belonging to the chain.
    pub members: Vec<String>,
}

/// Combined nuclide catalog and decay-chain list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclidesAndChainsDto {
    /// Sorted nuclide summaries.
    pub nuclides: Vec<NuclideSummaryDto>,
    /// Built-in decay chains.
    pub chains: Vec<DecayChainDto>,
}

/// Decay daughter product entry in [`NuclideDetailDto`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaughterProductDto {
    /// Daughter nuclide name.
    pub nuclide: String,
    /// Decay mode label (e.g. `"BetaMinus"`, `"Alpha"`).
    pub decay_mode: String,
    /// Branching ratio in percent (`0..=100`).
    pub branching_percent: Option<f64>,
}

/// Full nuclear decay details, emissions, and daughters for a single nuclide.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclideDetailDto {
    /// Canonical nuclide identifier.
    pub id: String,
    /// Human-readable nuclide name.
    pub display_name: String,
    /// Chemical element symbol.
    pub symbol: String,
    /// Atomic number (Z).
    pub atomic_number: u32,
    /// Mass number (A).
    pub mass_number: u32,
    /// Half-life in seconds, or `None` if stable.
    pub half_life_s: Option<f64>,
    /// Formatted half-life string.
    pub half_life_display: String,
    /// Nuclear data library citation reference.
    pub citation_ref: String,
    /// Plain-text formatted summary banner.
    pub formatted_summary: String,
    /// All cataloged emissions for this nuclide.
    pub emissions: Vec<EmissionDto>,
    /// Decay daughter products and branching ratios.
    pub daughters: Vec<DaughterProductDto>,
    /// Whether the nuclide is currently tracked on the plot.
    pub tracked: bool,
    /// Assigned overlay hex color when tracked.
    pub color: Option<String>,
}

/// Request payload for [`crate::commands::spectra::auto_match_rois`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMatchRoisRequestDto {
    /// Target spectrum name (defaults to the first visible foreground spectrum).
    pub spectrum_name: Option<String>,
    /// Half-width energy matching window in keV (defaults to 50.0 keV).
    pub window_kev: Option<f64>,
    /// When `true` (default), match only against currently tracked nuclides.
    pub match_only_shown: Option<bool>,
    /// When `true` (default), weight candidate scores by emission intensity.
    pub weight_by_intensity: Option<bool>,
    /// Optional minimum emission intensity threshold in percent.
    pub min_intensity_percent: Option<f64>,
}

/// Single ROI-to-emission match returned by [`crate::commands::spectra::auto_match_rois`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiMatchResultDto {
    /// Matched ROI tag.
    pub tag: String,
    /// Assigned candidate emission.
    pub emission: EmissionDto,
}

/// Request payload for [`crate::commands::spectra::run_peak_search`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakSearchRequestDto {
    /// Target spectrum name (defaults to the first visible foreground spectrum).
    pub spectrum_name: Option<String>,
    /// Detection significance threshold in sigma (clamped to `0.5..=50.0`, default 4.0).
    pub sensitivity_sigma: Option<f64>,
    /// Optional manual Savitzky-Golay / derivative window length in channels.
    pub manual_window_length: Option<usize>,
    /// Whether to split blended multiplet peaks (default `true`).
    pub split_blends: Option<bool>,
    /// Whether to add and fit detected peaks as 1D ROIs (default `true`).
    #[serde(default = "default_true")]
    pub add_rois: bool,
    /// Whether to clear existing ROIs before adding newly detected ones.
    #[serde(default)]
    pub clear_existing_rois: bool,
}

/// Single peak detected by automatic peak search.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedPeakDto {
    /// Left boundary channel index.
    pub left_channel: usize,
    /// Peak centroid channel index.
    pub center_channel: usize,
    /// Right boundary channel index.
    pub right_channel: usize,
    /// Left boundary in keV (or channels).
    pub x_low: f64,
    /// Peak centroid in keV (or channels).
    pub x_center: f64,
    /// Right boundary in keV (or channels).
    pub x_high: f64,
}

/// Full diagnostic traces and detected peaks returned by [`crate::commands::spectra::run_peak_search`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakSearchDiagnosticsDto {
    /// Analyzed spectrum name.
    pub spectrum_name: String,
    /// `true` if multi-scale continuum/SNR search was used; `false` for derivative search.
    pub is_multiscale: bool,
    /// Legend label for [`Self::primary_trace`].
    pub primary_label: String,
    /// Legend label for [`Self::secondary_trace`].
    pub secondary_label: String,
    /// Spectrum x-axis values in keV (or channels).
    pub x_axis: Vec<f64>,
    /// Spectrum foreground counts.
    pub spectrum_y: Vec<f64>,
    /// Primary diagnostic trace (adaptive continuum or first derivative).
    pub primary_trace: Vec<f64>,
    /// Secondary diagnostic trace (multi-scale SNR or second derivative).
    pub secondary_trace: Vec<f64>,
    /// Detected peak list.
    pub peaks: Vec<DetectedPeakDto>,
    /// Textual diagnostic log produced by the peak finder.
    pub log_info: String,
}

/// Request payload for [`crate::commands::spectrogram::start_spectrogram`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSpectrogramRequestDto {
    /// Output SQLite spectrogram database name.
    pub db_name: String,
    /// Connected detector name to record from.
    pub device: String,
    /// Row integration interval in seconds (minimum 0.1 s, default 1.0 s).
    pub interval: Option<f64>,
    /// Channel rebinning factor (`1`, `2`, `4`, or `8`, default `1`).
    pub channel_truncation: Option<usize>,
}

/// Request payload for [`crate::commands::spectrogram::update_spectrogram_roi`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSpectrogramRoiRequestDto {
    /// Spectrogram ROI tag to update.
    pub tag: String,
    /// Optional new lower energy bound in keV (or channels).
    pub x_low: Option<f64>,
    /// Optional new upper energy bound in keV (or channels).
    pub x_high: Option<f64>,
    /// Optional new display alias.
    pub alias: Option<String>,
    /// Whether to recompute historical ROI count series after changing bounds (default `true`).
    #[serde(default = "default_true")]
    pub recompute: bool,
}

/// Ground/field measurement summary attached to an N42 measurement report.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundMeasurementDto {
    /// Name of the detector used for the measurement.
    pub detector_name: String,
    /// Measurement start time in milliseconds since the Unix epoch.
    pub start_timestamp_ms: Option<i64>,
    /// Total measurement duration in seconds.
    pub measurement_time: f64,
    /// Total accumulated counts.
    pub accumulated_counts: f64,
    /// Total accumulated dose in µSv.
    pub accumulated_dose: f64,
    /// Mean count rate in CPS.
    pub mean_count_rate: f64,
    /// Mean dose rate in µSv/h.
    pub mean_dose_rate: f64,
    /// Stop/pause timestamps in milliseconds since the Unix epoch.
    #[serde(default)]
    pub stop_timestamps_ms: Vec<i64>,
    /// Time-series count-rate samples in CPS.
    #[serde(default)]
    pub count_rate_data: Vec<f64>,
    /// Time-series dose-rate samples in µSv/h.
    #[serde(default)]
    pub dose_rate_data: Vec<f64>,
    /// Elapsed time axis in seconds for the rate series.
    #[serde(default)]
    pub rate_axis: Vec<f64>,
}

/// Request payload for [`crate::commands::spectrogram::export_n42_report`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportN42ReportRequestDto {
    /// Optional spectrum name to embed (defaults to first loaded foreground spectrum or empty fallback).
    pub spectrum_name: Option<String>,
    /// Operator or author name.
    #[serde(default)]
    pub author_name: String,
    /// Free-text measurement location description.
    #[serde(default)]
    pub location: String,
    /// Measurement longitude in WGS84 decimal degrees.
    #[serde(default)]
    pub longitude: f64,
    /// Measurement latitude in WGS84 decimal degrees.
    #[serde(default)]
    pub latitude: f64,
    /// Weather description.
    #[serde(default)]
    pub weather: String,
    /// Wind direction label (e.g. `"NW"`).
    #[serde(default)]
    pub wind_direction: String,
    /// Wind speed in meters per second.
    #[serde(default)]
    pub wind_speed: f64,
    /// Ambient air temperature in °C.
    #[serde(default)]
    pub air_temperature: f64,
    /// Free-text operator remark.
    #[serde(default)]
    pub remark: String,
    /// Optional foreground ground measurement summary.
    pub fg_measurement: Option<GroundMeasurementDto>,
    /// Optional background ground measurement summary.
    pub bg_measurement: Option<GroundMeasurementDto>,
    /// Export delivery mode (defaults to [`ExportModeDto::Saf`]).
    pub mode: Option<ExportModeDto>,
    /// Optional output filename stem.
    pub file_name: Option<String>,
}

/// Sampled detector resolution (FWHM vs. energy) or intrinsic efficiency curve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentCurveDto {
    /// Analytical model name label.
    pub label: String,
    /// Evaluated curve energies in keV.
    pub x_kev: Vec<f64>,
    /// Evaluated curve values (FWHM in keV or intrinsic efficiency).
    pub y: Vec<f64>,
    /// Measured reference energies in keV.
    pub point_x_kev: Vec<f64>,
    /// Measured reference values at [`Self::point_x_kev`].
    pub point_y: Vec<f64>,
}

/// Single indexed entry in the local data library (spectrum, spectrogram, ROI set, or instrument).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItemDto {
    /// Item category (`"spectrum"`, `"spectrogram"`, `"roi"`, `"uniqueInstrument"`, `"genericInstrument"`).
    pub kind: String,
    /// Absolute filesystem path to the item on device storage.
    pub path: String,
    /// Basename including extension.
    pub file_name: String,
    /// Display name from file header or filename stem.
    pub name: String,
    /// Optional user remark.
    pub remark: Option<String>,
    /// Optional associated instrument model.
    pub instrument_model: Option<String>,
    /// Optional associated unique instrument ID.
    pub instrument_id: Option<String>,
    /// File size on disk in bytes.
    pub size_bytes: u64,
    /// File modification time in whole seconds since the Unix epoch.
    pub modified_unix_s: Option<u64>,
    /// Instrument manufacturer (populated for instrument entries).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Detector type classification (populated for instrument entries).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_type: Option<String>,
    /// Scintillator/semiconductor crystal material (populated for instrument entries).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_material: Option<String>,
    /// Crystal geometry/shape description (populated for instrument entries).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_shape: Option<String>,
    /// Saved energy calibration polynomial coefficients (unique instruments only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Evaluated FWHM resolution curve (instrument entries only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_curve: Option<InstrumentCurveDto>,
    /// Evaluated intrinsic efficiency curve (instrument entries only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efficiency_curve: Option<InstrumentCurveDto>,
}

/// Complete categorized inventory of all files indexed in the local data library.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInventoryDto {
    /// Indexed 1D spectrum XML files.
    pub spectra: Vec<LibraryItemDto>,
    /// Indexed 2D spectrogram SQLite `.db` files.
    pub spectrograms: Vec<LibraryItemDto>,
    /// Indexed ROI set XML files.
    pub rois: Vec<LibraryItemDto>,
    /// Indexed unique instrument profiles.
    pub unique_instruments: Vec<LibraryItemDto>,
    /// Indexed generic instrument templates.
    pub generic_instruments: Vec<LibraryItemDto>,
}

/// Request payload for [`crate::commands::storage::update_library_spectrum`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLibrarySpectrumRequestDto {
    /// Absolute path to the existing library spectrum XML file.
    pub path: String,
    /// Optional updated spectrum name.
    pub name: Option<String>,
    /// Optional updated remark.
    pub remark: Option<String>,
    /// Optional updated calibration coefficients in descending polynomial order.
    pub calibration_coefficients: Option<Vec<f64>>,
}

/// Request payload for [`crate::commands::storage::update_library_rois`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLibraryRoisRequestDto {
    /// Absolute path to the existing ROI library XML file.
    pub path: String,
    /// Updated ROI set name.
    pub name: String,
    /// Optional loaded spectrum name whose ROIs should replace the saved set.
    pub source_spectrum: Option<String>,
}

/// Request payload for [`crate::commands::storage::save_library_instrument`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLibraryInstrumentRequestDto {
    /// Existing library key or name when updating an instrument in place.
    pub old_key: Option<String>,
    /// `true` for a unique serialized instrument, `false` for a generic model template.
    pub is_unique: bool,
    /// Unique instrument name (required when `is_unique` is `true`).
    pub name: Option<String>,
    /// Instrument model name.
    pub model: String,
    /// Instrument manufacturer.
    #[serde(default)]
    pub manufacturer: String,
    /// Detector type classification.
    #[serde(default)]
    pub detector_type: String,
    /// Optional detector crystal material.
    pub detector_material: Option<String>,
    /// Optional detector crystal shape/dimensions.
    pub detector_shape: Option<String>,
    /// Free-text remark.
    #[serde(default)]
    pub remark: String,
    /// Optional energy calibration polynomial coefficients (unique instruments only).
    pub calibration_coefficients: Option<Vec<f64>>,
}

/// Item descriptor passed to [`crate::commands::storage::delete_library_items`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteLibraryItemRequestDto {
    /// Library category (`"spectrum"`, `"spectrogram"`, `"roi"`, `"uniqueInstrument"`, `"genericInstrument"`).
    pub kind: String,
    /// Absolute filesystem path of the item.
    pub path: String,
    /// Optional instrument registry key when deleting an instrument.
    pub instrument_key: Option<String>,
}

/// Request payload for [`crate::commands::storage::export_library_items`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLibraryItemsRequestDto {
    /// Library category of the selected items.
    pub kind: String,
    /// Absolute filesystem paths of items to export.
    pub paths: Vec<String>,
    /// Target export format: `"xml"`, `"n42"`, `"db"`, `"csv"`, or `"xlsx"`.
    pub format: Option<String>,
    /// When exporting a spectrogram to `.xlsx`, whether to include full per-row channel spectra.
    #[serde(default)]
    pub export_spectrum_data: bool,
    /// Delivery mode (defaults to [`ExportModeDto::Saf`]).
    pub mode: Option<ExportModeDto>,
}

/// Single geotagged radiation survey track point for map display and `GeoJSON` export.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackPointDto {
    /// Sample timestamp in seconds since the Unix epoch.
    pub timestamp: f64,
    /// WGS84 longitude in decimal degrees.
    pub longitude: f64,
    /// WGS84 latitude in decimal degrees.
    pub latitude: f64,
    /// Count rate in CPS, if present.
    pub count_rate: Option<f64>,
    /// Dose rate in µSv/h, if present.
    pub dose_rate: Option<f64>,
    /// Optional per-ROI counts keyed by ROI tag or column name.
    #[serde(default)]
    pub roi_counts: HashMap<String, Option<f64>>,
}

/// Parsed radiation survey track with both structured points and a `GeoJSON` `FeatureCollection`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapTrackDto {
    /// Track display name derived from the filename stem.
    pub name: String,
    /// Parsed geotagged survey points.
    pub points: Vec<TrackPointDto>,
    /// Ready-to-render `GeoJSON` `FeatureCollection` representation.
    pub geojson: Value,
}

/// Evaluated 2D Universal Kriging posterior mean and $1\sigma$ uncertainty grid for mobile maps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpatialKrigingGridDto {
    /// Number of latitude rows.
    pub rows: usize,
    /// Number of longitude columns.
    pub cols: usize,
    /// Southern grid outer edge in decimal degrees.
    pub lat_min: f64,
    /// Northern grid outer edge in decimal degrees.
    pub lat_max: f64,
    /// Western grid outer edge in decimal degrees.
    pub lon_min: f64,
    /// Eastern grid outer edge in decimal degrees.
    pub lon_max: f64,
    /// Row cell-center latitudes (`len == rows`).
    pub lats: Vec<f64>,
    /// Column cell-center longitudes (`len == cols`).
    pub lons: Vec<f64>,
    /// Row-major (`r * cols + c`) Kriging posterior predictive mean values.
    pub mean: Vec<f64>,
    /// Row-major (`r * cols + c`) Kriging posterior latent $1\sigma$ uncertainty values.
    pub stderr: Vec<f64>,
    /// `(min, max)` finite range of [`Self::mean`].
    pub mean_range: (f64, f64),
    /// `(min, max)` finite range of [`Self::stderr`].
    pub stderr_range: (f64, f64),
    /// Fitted Matérn-5/2 spatial length scale in meters.
    pub length_scale_m: f64,
    /// Number of deduplicated spatial bins used to fit the GP.
    pub unique_points: usize,
}

impl From<luracs_core::SpatialKrigingGrid> for SpatialKrigingGridDto {
    fn from(g: luracs_core::SpatialKrigingGrid) -> Self {
        Self {
            rows: g.rows,
            cols: g.cols,
            lat_min: g.lat_min,
            lat_max: g.lat_max,
            lon_min: g.lon_min,
            lon_max: g.lon_max,
            lats: g.lats,
            lons: g.lons,
            mean: g.mean,
            stderr: g.stderr,
            mean_range: g.mean_range,
            stderr_range: g.stderr_range,
            length_scale_m: g.length_scale_m,
            unique_points: g.unique_points,
        }
    }
}

/// Single measured-vs-reference calibration pair for polynomial energy calibration.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationPointInputDto {
    /// Measured peak position (channel index or current uncalibrated/recalibrated x-value).
    pub measured: f64,
    /// Known reference photopeak energy in keV.
    pub reference_kev: f64,
    /// Optional 1-sigma uncertainty on [`Self::measured`] (enables ODR when provided for all points).
    #[serde(default)]
    pub measured_err: Option<f64>,
}

/// Residual confidence band around the fitted energy calibration curve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfidenceBandDto {
    /// Fitted energy values in keV along the evaluation grid.
    pub x: Vec<f64>,
    /// Lower residual band offset (`lower_kev - fitted_kev`) in keV.
    pub lower: Vec<f64>,
    /// Upper residual band offset (`upper_kev - fitted_kev`) in keV.
    pub upper: Vec<f64>,
}

/// Request payload for [`crate::commands::system::calc_energy_calibration`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalcEnergyCalibrationRequestDto {
    /// Optional loaded spectrum name to obtain channel count and existing x-axis.
    pub spectrum_name: Option<String>,
    /// Fallback channel count when `spectrum_name` is omitted (defaults to 1024).
    pub channels: Option<usize>,
    /// Polynomial degree (`1`, `2`, or `3`).
    pub degree: usize,
    /// Measured-vs-reference calibration points.
    pub points: Vec<CalibrationPointInputDto>,
}

/// Per-point calibration residual in keV.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationResidualDto {
    /// Channel index used in the fit.
    pub channel: f64,
    /// Reference photopeak energy in keV.
    pub reference_kev: f64,
    /// Polynomial-predicted energy in keV.
    pub fitted_kev: f64,
    /// Residual (`fitted_kev - reference_kev`) in keV.
    pub residual_kev: f64,
}

/// Result of polynomial energy calibration returned by [`crate::commands::system::calc_energy_calibration`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnergyCalibrationResultDto {
    /// Polynomial degree (`1..=3`).
    pub degree: usize,
    /// Coefficients in descending order `[a_n, ..., a_0]` matching `Spectrum::apply_calibration`.
    pub coefficients: Vec<f64>,
    /// Coefficients in ascending order `[a_0, a_1, ...]` for display spinboxes.
    pub coefficients_ascending: Vec<f64>,
    /// Resolved reference channel positions used in the fit.
    pub reference_channels: Vec<f64>,
    /// Reference energies in keV used in the fit.
    pub reference_energies: Vec<f64>,
    /// Per-point fit residuals in keV.
    pub residuals: Vec<CalibrationResidualDto>,
    /// Maximum absolute residual across all calibration points in keV.
    pub max_abs_residual_kev: f64,
    /// Preview calibrated energy axis in keV across all channels.
    pub preview_x_kev: Vec<f64>,
    /// Whether Orthogonal Distance Regression (ODR) was used instead of OLS.
    #[serde(default)]
    pub used_odr: bool,
    /// Optional residual confidence band produced when ODR is used.
    #[serde(default)]
    pub confidence_band: Option<ConfidenceBandDto>,
}

/// Request payload for [`crate::commands::system::apply_energy_calibration`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyEnergyCalibrationRequestDto {
    /// Target scope: `"spectrum"`, `"instrument"`, or `"both"`.
    pub target: String,
    /// Target spectrum name.
    pub spectrum_name: String,
    /// Optional unique instrument name (defaults to the instrument attached to `spectrum_name`).
    pub instrument_name: Option<String>,
    /// Optional polynomial degree override.
    pub degree: Option<u32>,
    /// Polynomial coefficients in descending order `[a_n, ..., a_0]`.
    pub coefficients: Vec<f64>,
    /// Reference channel positions persisted with the unique instrument.
    #[serde(default)]
    pub reference_channels: Vec<f64>,
    /// Reference energies in keV persisted with the unique instrument.
    #[serde(default)]
    pub reference_energies: Vec<f64>,
}

/// Single settings field update entry passed to [`crate::commands::system::update_settings`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatchEntryDto {
    /// Settings category name (e.g. `"plotting"`, `"theme"`, `"gps"`).
    pub category: String,
    /// Field name within `category`.
    pub field: String,
    /// New JSON value for the field.
    pub value: Value,
}

/// Summary entry for a registered UI theme returned by [`crate::commands::system::list_themes`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSummaryDto {
    /// Internal theme identifier.
    pub name: String,
    /// Human-readable display label.
    pub display_name: String,
    /// Theme polarity (`"light"` or `"dark"`).
    pub variant: String,
    /// Whether this theme is currently active.
    pub active: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_device_setting_dto_matches_typescript_wire_contract() {
        let kind_json = serde_json::to_string(&DeviceSettingKindDto::Action).unwrap();
        assert_eq!(kind_json, r#"{"kind":"action"}"#);
        let parsed_kind: DeviceSettingKindDto = serde_json::from_str(&kind_json).unwrap();
        assert!(matches!(parsed_kind, DeviceSettingKindDto::Action));

        let val_json = serde_json::to_string(&DeviceSettingValueDto::Action).unwrap();
        assert_eq!(val_json, r#"{"type":"action"}"#);
        let parsed_val: DeviceSettingValueDto = serde_json::from_str(&val_json).unwrap();
        assert!(matches!(parsed_val, DeviceSettingValueDto::Action));

        let fb_json = serde_json::to_string(&DeviceSettingFeedbackDto {
            version: 3,
            id: "hv_volts".to_string(),
            ok: false,
            error: Some("out of range".to_string()),
        })
        .unwrap();
        assert_eq!(
            fb_json,
            r#"{"version":3,"id":"hv_volts","ok":false,"error":"out of range"}"#
        );
    }
}
