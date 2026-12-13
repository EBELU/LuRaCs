use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri_plugin_luracs_android::{ImportedSafFile, SavedFileResult, UsbAttachmentEvent};

pub use crate::pmtiles::PmtilesHeaderInfoDto;
pub use crate::resources::DocTopicDto;

/// Converts non-finite floats (`NaN`, `±Infinity`) into `None` so JSON serialization never fails.
#[inline]
pub fn finite_opt(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Replaces non-finite floats (`NaN`, `±Infinity`) with `fallback`.
#[inline]
pub fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

#[inline]
pub fn sanitize_f64_vec(slice: &[f64]) -> Vec<f64> {
    slice.iter().map(|&v| finite_or(v, 0.0)).collect()
}

#[inline]
pub fn sanitize_f64_opt_vec(slice: &[f64]) -> Vec<Option<f64>> {
    slice.iter().map(|&v| finite_opt(v)).collect()
}

pub fn color_to_hex(c: luracs_domain::Color) -> String {
    let [r, g, b, a] = c.to_array();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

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

// ===========================================================================
// Tier 2: Bootstrap & Coalesced JSON Events
// ===========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorCapabilitiesDto {
    pub supports_calibration: bool,
    pub supports_hv_and_amp: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorRealTimeDto {
    pub cps: f64,
    pub dr: f64,
    pub dead_time: Option<f64>,
    pub cps_error: Option<f64>,
    pub dr_error: Option<f64>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorStatusDto {
    pub battery: Option<u8>,
    pub temperature: Option<f64>,
    pub charging: bool,
    pub total_dose: Option<f64>,
    pub total_uptime: Option<f64>,
    pub voltage: Option<f64>,
    pub desired_voltage: Option<f64>,
    pub lower_level_discriminator: Option<f64>,
    pub upper_level_discriminator: Option<f64>,
    pub fine_gain: Option<f64>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorSummaryDto {
    pub name: String,
    pub model: String,
    pub channels: usize,
    pub connection_type: String,
    pub state: String,
    pub acquiring: bool,
    pub capabilities: DetectorCapabilitiesDto,
    pub status: Option<DetectorStatusDto>,
    pub real_time: Option<DetectorRealTimeDto>,
    pub cps_history: Vec<Option<f64>>,
    pub dr_history: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsFixDto {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub altitude: Option<f64>,
    pub speed: Option<f64>,
    pub course: Option<f64>,
    pub fix_type: u32,
    pub valid: bool,
    pub update_rate: f64,
    pub source: String,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsStatusDto {
    pub connected: bool,
    pub android_gps_active: bool,
    pub latest_fix: Option<GpsFixDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmissionDto {
    pub parent_nuclide: Option<String>,
    pub energy_kev: Option<f64>,
    pub intensity_percent: Option<f64>,
    pub emission_type: Option<String>,
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiFitDto {
    pub lower: f64,
    pub upper: f64,
    pub region_lower: Option<f64>,
    pub region_upper: Option<f64>,
    pub amplitude: Option<f64>,
    pub amplitude_err: Option<f64>,
    pub mu: Option<f64>,
    pub mu_err: Option<f64>,
    pub sigma: Option<f64>,
    pub sigma_err: Option<f64>,
    pub fwhm: Option<f64>,
    pub fwhm_err: Option<f64>,
    pub gross_counts: Option<f64>,
    pub gross_counts_err: Option<f64>,
    pub bkg_counts: Option<f64>,
    pub bkg_counts_err: Option<f64>,
    pub net_counts: Option<f64>,
    pub net_counts_err: Option<f64>,
    pub peak_area: Option<f64>,
    pub peak_area_err: Option<f64>,
    #[serde(default)]
    pub reduced_chisq: Option<f64>,
    #[serde(default)]
    pub p_value: Option<f64>,
    #[serde(default)]
    pub dof: usize,
    #[serde(default)]
    pub durbin_watson: Option<f64>,
    #[serde(default)]
    pub runs_p_value: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiDto {
    pub tag: String,
    pub alias: String,
    pub spectrum: String,
    pub owner_spectrum: Option<String>,
    pub x_low: f64,
    pub x_high: f64,
    pub region_low: f64,
    pub region_high: f64,
    pub fit_type: String,
    pub bkg_type: String,
    pub bkg_est_channels: i32,
    pub roi_counts: f64,
    pub live_time: f64,
    pub merge: bool,
    pub movable: bool,
    pub weighting: String,
    pub selected: bool,
    pub group_size: usize,
    pub color: String,
    pub emission: Option<EmissionDto>,
    pub fit: Option<RoiFitDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitGroupCurveDto {
    pub spectrum: String,
    pub x_min: f64,
    pub x_max: f64,
    pub x: Vec<f64>,
    pub gaussian_y: Vec<f64>,
    pub background_y: Option<Vec<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumMetadataDto {
    pub name: String,
    pub channels: usize,
    pub remark: String,
    pub connection: Option<String>,
    pub instrument_name: Option<String>,
    pub instrument_model: Option<String>,
    pub instrument_id: Option<String>,
    pub has_foreground: bool,
    pub has_background: bool,
    pub live_time: f64,
    pub real_time: f64,
    pub total_counts: u64,
    pub bg_live_time: f64,
    pub bg_total_counts: u64,
    pub calibrated: bool,
    pub calibration_coefficients: Option<Vec<f64>>,
    pub show_in_plot: bool,
    pub color_foreground: String,
    pub color_background: String,
    pub x_min: f64,
    pub x_max: f64,
    pub rois: Vec<RoiDto>,
    pub fit_curves: Vec<FitGroupCurveDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectraSnapshotDto {
    pub spectra: Vec<SpectrumMetadataDto>,
    pub rois: Vec<RoiDto>,
    pub selected_roi: Option<String>,
    pub is_cps: bool,
    pub is_bkg_sub: bool,
    pub tabbed_spectrum_view: bool,
    pub tracked_nuclides: Vec<TrackedNuclideDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedNuclideDto {
    pub name: String,
    pub color: String,
    pub emissions: Vec<EmissionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrogramRoiDto {
    pub tag: String,
    pub alias: String,
    pub x_low: f64,
    pub x_high: f64,
    pub movable: bool,
    pub emission: Option<EmissionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrogramSummaryDto {
    pub db_name: String,
    pub instrument: String,
    pub status: String,
    pub paused: bool,
    pub n_rows: usize,
    pub channels: usize,
    pub concat: usize,
    pub save_interval: f64,
    pub start_date: f64,
    pub duration: f64,
    pub total_dose_sv: f64,
    pub calibration_coefficients: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeTokensDto {
    pub name: String,
    pub display_name: String,
    pub variant: String,
    pub version: u64,
    pub color_scheme: String,
    pub background: String,
    pub surface: String,
    pub surface_raised: String,
    pub text: String,
    pub text_muted: String,
    pub accent: String,
    pub accent_hover: String,
    pub border: String,
    pub error: String,
    pub warning: String,
    pub success: String,
    pub plot_background: String,
    pub plot_grid: String,
    pub plot_axis: String,
    pub plot_series: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub theme: Value,
    pub plotting: Value,
    pub importing: Value,
    pub scanning: Value,
    pub gps: Value,
    pub optimizer: Value,
    pub real_time: Value,
    pub spectrogram: Value,
    pub logging: Value,
    pub connections: Value,
    pub workspace: Value,
    pub session: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapSnapshotDto {
    pub version: String,
    pub platform: String,
    pub detectors: Vec<DetectorSummaryDto>,
    pub acquiring: bool,
    pub gps: GpsStatusDto,
    pub spectra_snapshot: SpectraSnapshotDto,
    pub spectrograms: Vec<SpectrogramSummaryDto>,
    pub spectrogram_rois: Vec<SpectrogramRoiDto>,
    pub theme: ThemeTokensDto,
    pub settings: SettingsDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappingPointDto {
    pub timestamp: f64,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub count_rate: Option<f64>,
    pub dose_rate: Option<f64>,
    pub roi_counts: HashMap<String, Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappingBufferDto {
    pub logger_name: String,
    pub points: Vec<MappingPointDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CoreEventDto {
    #[serde(rename_all = "camelCase")]
    DeviceWrapped { name: String },
    #[serde(rename_all = "camelCase")]
    DeviceStateUpdated { name: String, state: String },
    #[serde(rename_all = "camelCase")]
    DeviceConnected { name: String },
    #[serde(rename_all = "camelCase")]
    DeviceRemoved { name: String },
    #[serde(rename_all = "camelCase")]
    DeviceError { name: String, error: String },
    #[serde(rename_all = "camelCase")]
    RealTimeUpdated {
        name: String,
        data: DetectorRealTimeDto,
    },
    #[serde(rename_all = "camelCase")]
    StatusUpdated {
        name: String,
        data: DetectorStatusDto,
    },
    #[serde(rename_all = "camelCase")]
    RealTimeBuffersUpdated {
        name: String,
        cps: Vec<Option<f64>>,
        dr: Vec<Option<f64>>,
    },
    #[serde(rename_all = "camelCase")]
    GpsConnection { connected: bool },
    #[serde(rename_all = "camelCase")]
    GpsUpdated { fix: GpsFixDto },
    #[serde(rename_all = "camelCase")]
    DeviceGpsUpdated { name: String, fix: GpsFixDto },
    #[serde(rename_all = "camelCase")]
    GpsError { title: String, message: String },
    #[serde(rename_all = "camelCase")]
    BluetoothFound {
        devices: Vec<BleDiscoveredDeviceDto>,
    },
    #[serde(rename_all = "camelCase")]
    BluetoothError { message: String },
    #[serde(rename_all = "camelCase")]
    SpectrumCreated { name: String },
    #[serde(rename_all = "camelCase")]
    SpectrumUpdated { name: String },
    #[serde(rename_all = "camelCase")]
    SpectrumRemoved { name: String },
    #[serde(rename_all = "camelCase")]
    SpectrumRenamed { old_name: String, new_name: String },
    #[serde(rename_all = "camelCase")]
    BackgroundRemoved { name: String },
    #[serde(rename_all = "camelCase")]
    VisibilityChanged { name: String, visible: bool },
    #[serde(rename_all = "camelCase")]
    ColorUpdated { name: String },
    #[serde(rename_all = "camelCase")]
    RoiCreated { tag: String },
    #[serde(rename_all = "camelCase")]
    RoiUpdated {
        tag: String,
        spectrum: String,
        roi: Box<RoiDto>,
    },
    #[serde(rename_all = "camelCase")]
    RoiDeleted { tag: String },
    #[serde(rename_all = "camelCase")]
    RoiCpsChanged { is_cps: bool },
    #[serde(rename_all = "camelCase")]
    RoiBkgSubChanged { is_bkg_sub: bool },
    #[serde(rename_all = "camelCase")]
    SpectrumFitCurvesUpdated {
        spectrum: String,
        fit_curves: Vec<FitGroupCurveDto>,
    },
    #[serde(rename_all = "camelCase")]
    SpectrogramStarted { name: String },
    #[serde(rename_all = "camelCase")]
    SpectrogramClosed { name: String },
    #[serde(rename_all = "camelCase")]
    SpectrogramDequeResized,
    #[serde(rename_all = "camelCase")]
    SpectrogramUpdated { summary: SpectrogramSummaryDto },
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiAdded { roi: SpectrogramRoiDto },
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiUpdated { roi: SpectrogramRoiDto },
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiRemoved { roi: SpectrogramRoiDto },
    #[serde(rename_all = "camelCase")]
    SpectrogramRoiCountsUpdated {
        logger_name: String,
        counts: HashMap<String, Vec<Option<f64>>>,
    },
    #[serde(rename_all = "camelCase")]
    MapBufferUpdated { buffer: MappingBufferDto },
    #[serde(rename_all = "camelCase")]
    LibraryIndexUpdated { kind: String },
    #[serde(rename_all = "camelCase")]
    IoStatus { message: String },
    #[serde(rename_all = "camelCase")]
    IoError { title: String, message: String },
    #[serde(rename_all = "camelCase")]
    ThemeChanged { theme: Box<ThemeTokensDto> },
    #[serde(rename_all = "camelCase")]
    NuclideTrackingChanged {
        nuclide: String,
        show: bool,
        color: String,
    },
    #[serde(rename_all = "camelCase")]
    SettingsChanged { category: String, field: String },
    #[serde(rename_all = "camelCase")]
    UsbAttachmentChanged { event: UsbAttachmentEvent },
    #[serde(rename_all = "camelCase")]
    ExternalFilesOpened { files: Vec<ImportedSafFile> },
    #[serde(rename_all = "camelCase")]
    AcquisitionStateChanged { acquiring: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreEventBatchDto {
    pub tick_seq: u64,
    pub timestamp_ms: u64,
    pub events: Vec<CoreEventDto>,
}

// ===========================================================================
// Tier 3: Domain Command Requests & Responses
// ===========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleDiscoveredDeviceDto {
    pub name: Option<String>,
    pub address: String,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectBleRequestDto {
    pub name: Option<String>,
    pub address: String,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectUsbRequestDto {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial: Option<String>,
    pub device_name: Option<String>,
    pub product_name: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectNetworkRequestDto {
    pub address: String,
    pub kind: Option<String>,
    #[serde(default)]
    pub use_gps: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum DeviceCommandRequestDto {
    StartAcquisition,
    StopAcquisition,
    ResetSpectrum,
    #[serde(rename_all = "camelCase")]
    SetCalibration {
        coefficients: Vec<f64>,
    },
    #[serde(rename_all = "camelCase")]
    SetHvEnabled {
        enabled: bool,
    },
    #[serde(rename_all = "camelCase")]
    SetHv {
        volts: f64,
    },
    #[serde(rename_all = "camelCase")]
    SetLld {
        value: f64,
    },
    #[serde(rename_all = "camelCase")]
    SetUld {
        value: f64,
    },
    #[serde(rename_all = "camelCase")]
    SetFineGain {
        value: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DeviceSettingKindDto {
    Bool,
    Float {
        min: f64,
        max: f64,
        step: f64,
        unit: String,
    },
    Int {
        min: i64,
        max: i64,
        unit: String,
    },
    Choice {
        options: Vec<String>,
    },
    CalibrationPoly {
        degree: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum DeviceSettingValueDto {
    Bool(bool),
    Float(f64),
    Int(i64),
    Choice(String),
    CalibrationPoly(Vec<f64>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingDescriptorDto {
    pub id: String,
    pub group: String,
    pub label: String,
    pub kind: DeviceSettingKindDto,
    pub default_value: DeviceSettingValueDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingFeedbackDto {
    pub id: String,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingsSnapshotDto {
    pub device: String,
    pub model: String,
    pub version: u64,
    pub schema: Vec<DeviceSettingDescriptorDto>,
    pub values: std::collections::HashMap<String, DeviceSettingValueDto>,
    pub last_feedback: Option<DeviceSettingFeedbackDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportModeDto {
    Saf,
    Share,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrumExportFormatDto {
    N42,
    Spe,
    Csv,
    Xlsx,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResultDto {
    pub mode: ExportModeDto,
    pub file_names: Vec<String>,
    pub saved: Option<SavedFileResult>,
    pub shared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakFeatureLineDto {
    pub label: String,
    pub energy_kev: Option<f64>,
    pub default_color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakFeaturesDto {
    pub input_energy_kev: f64,
    pub features: Vec<PeakFeatureLineDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddRoiRequestDto {
    pub x_low: f64,
    pub x_high: f64,
    pub alias: Option<String>,
    pub owner_spectrum: Option<String>,
    pub fit_type: Option<String>,
    pub bkg_type: Option<String>,
    pub bkg_est_channels: Option<usize>,
    pub merge: Option<bool>,
    pub movable: Option<bool>,
    pub weighting: Option<String>,
    #[serde(default = "default_true")]
    pub select: bool,
    #[serde(default = "default_true")]
    pub fit: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiSettingsPatchDto {
    pub alias: Option<String>,
    pub fit_type: Option<String>,
    pub bkg_type: Option<String>,
    pub bkg_est_channels: Option<usize>,
    pub merge: Option<bool>,
    pub movable: Option<bool>,
    pub weighting: Option<String>,
    pub emission_nuclide: Option<String>,
    pub emission_energy_kev: Option<f64>,
    #[serde(default)]
    pub clear_emission: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclideSummaryDto {
    pub id: String,
    pub display_name: String,
    pub symbol: String,
    pub atomic_number: u32,
    pub mass_number: u32,
    pub half_life_s: Option<f64>,
    pub half_life_display: String,
    pub emission_count: usize,
    pub tracked: bool,
    pub color: Option<String>,
    #[serde(default)]
    pub element_name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub has_gamma: bool,
    #[serde(default)]
    pub has_xray: bool,
    #[serde(default)]
    pub has_alpha: bool,
    #[serde(default)]
    pub has_beta: bool,
    #[serde(default)]
    pub has_photons: bool,
    #[serde(default)]
    pub top_photon_energies_kev: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecayChainDto {
    pub name: String,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclidesAndChainsDto {
    pub nuclides: Vec<NuclideSummaryDto>,
    pub chains: Vec<DecayChainDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaughterProductDto {
    pub nuclide: String,
    pub decay_mode: String,
    pub branching_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NuclideDetailDto {
    pub id: String,
    pub display_name: String,
    pub symbol: String,
    pub atomic_number: u32,
    pub mass_number: u32,
    pub half_life_s: Option<f64>,
    pub half_life_display: String,
    pub citation_ref: String,
    pub formatted_summary: String,
    pub emissions: Vec<EmissionDto>,
    pub daughters: Vec<DaughterProductDto>,
    pub tracked: bool,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMatchRoisRequestDto {
    pub spectrum_name: Option<String>,
    pub window_kev: Option<f64>,
    pub match_only_shown: Option<bool>,
    pub weight_by_intensity: Option<bool>,
    pub min_intensity_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiMatchResultDto {
    pub tag: String,
    pub emission: EmissionDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakSearchRequestDto {
    pub spectrum_name: Option<String>,
    pub sensitivity_sigma: Option<f64>,
    pub manual_window_length: Option<usize>,
    pub split_blends: Option<bool>,
    #[serde(default = "default_true")]
    pub add_rois: bool,
    #[serde(default)]
    pub clear_existing_rois: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedPeakDto {
    pub left_channel: usize,
    pub center_channel: usize,
    pub right_channel: usize,
    pub x_low: f64,
    pub x_center: f64,
    pub x_high: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakSearchDiagnosticsDto {
    pub spectrum_name: String,
    pub is_multiscale: bool,
    pub primary_label: String,
    pub secondary_label: String,
    pub x_axis: Vec<f64>,
    pub spectrum_y: Vec<f64>,
    pub primary_trace: Vec<f64>,
    pub secondary_trace: Vec<f64>,
    pub peaks: Vec<DetectedPeakDto>,
    pub log_info: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSpectrogramRequestDto {
    pub db_name: String,
    pub device: String,
    pub interval: Option<f64>,
    pub channel_truncation: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSpectrogramRoiRequestDto {
    pub tag: String,
    pub x_low: Option<f64>,
    pub x_high: Option<f64>,
    pub alias: Option<String>,
    #[serde(default = "default_true")]
    pub recompute: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundMeasurementDto {
    pub detector_name: String,
    pub start_timestamp_ms: Option<i64>,
    pub measurement_time: f64,
    pub accumulated_counts: f64,
    pub accumulated_dose: f64,
    pub mean_count_rate: f64,
    pub mean_dose_rate: f64,
    #[serde(default)]
    pub stop_timestamps_ms: Vec<i64>,
    #[serde(default)]
    pub count_rate_data: Vec<f64>,
    #[serde(default)]
    pub dose_rate_data: Vec<f64>,
    #[serde(default)]
    pub rate_axis: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportN42ReportRequestDto {
    pub spectrum_name: Option<String>,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub longitude: f64,
    #[serde(default)]
    pub latitude: f64,
    #[serde(default)]
    pub weather: String,
    #[serde(default)]
    pub wind_direction: String,
    #[serde(default)]
    pub wind_speed: f64,
    #[serde(default)]
    pub air_temperature: f64,
    #[serde(default)]
    pub remark: String,
    pub fg_measurement: Option<GroundMeasurementDto>,
    pub bg_measurement: Option<GroundMeasurementDto>,
    pub mode: Option<ExportModeDto>,
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentCurveDto {
    pub label: String,
    pub x_kev: Vec<f64>,
    pub y: Vec<f64>,
    pub point_x_kev: Vec<f64>,
    pub point_y: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItemDto {
    pub kind: String,
    pub path: String,
    pub file_name: String,
    pub name: String,
    pub remark: Option<String>,
    pub instrument_model: Option<String>,
    pub instrument_id: Option<String>,
    pub size_bytes: u64,
    pub modified_unix_s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_material: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_shape: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration_coefficients: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_curve: Option<InstrumentCurveDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efficiency_curve: Option<InstrumentCurveDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInventoryDto {
    pub spectra: Vec<LibraryItemDto>,
    pub spectrograms: Vec<LibraryItemDto>,
    pub rois: Vec<LibraryItemDto>,
    pub unique_instruments: Vec<LibraryItemDto>,
    pub generic_instruments: Vec<LibraryItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLibrarySpectrumRequestDto {
    pub path: String,
    pub name: Option<String>,
    pub remark: Option<String>,
    pub calibration_coefficients: Option<Vec<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLibraryRoisRequestDto {
    pub path: String,
    pub name: String,
    pub source_spectrum: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLibraryInstrumentRequestDto {
    pub old_key: Option<String>,
    pub is_unique: bool,
    pub name: Option<String>,
    pub model: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub detector_type: String,
    pub detector_material: Option<String>,
    pub detector_shape: Option<String>,
    #[serde(default)]
    pub remark: String,
    pub calibration_coefficients: Option<Vec<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteLibraryItemRequestDto {
    pub kind: String,
    pub path: String,
    pub instrument_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLibraryItemsRequestDto {
    pub kind: String,
    pub paths: Vec<String>,
    /// `"xml"`, `"db"`, `"csv"`, `"xlsx"`
    pub format: Option<String>,
    #[serde(default)]
    pub export_spectrum_data: bool,
    pub mode: Option<ExportModeDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackPointDto {
    pub timestamp: f64,
    pub longitude: f64,
    pub latitude: f64,
    pub count_rate: Option<f64>,
    pub dose_rate: Option<f64>,
    #[serde(default)]
    pub roi_counts: HashMap<String, Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapTrackDto {
    pub name: String,
    pub points: Vec<TrackPointDto>,
    pub geojson: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationPointInputDto {
    pub measured: f64,
    pub reference_kev: f64,
    #[serde(default)]
    pub measured_err: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfidenceBandDto {
    pub x: Vec<f64>,
    pub lower: Vec<f64>,
    pub upper: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalcEnergyCalibrationRequestDto {
    pub spectrum_name: Option<String>,
    pub channels: Option<usize>,
    pub degree: usize,
    pub points: Vec<CalibrationPointInputDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationResidualDto {
    pub channel: f64,
    pub reference_kev: f64,
    pub fitted_kev: f64,
    pub residual_kev: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnergyCalibrationResultDto {
    pub degree: usize,
    /// Descending order `[a_n, ..., a_0]` matching `Spectrum::apply_calibration`.
    pub coefficients: Vec<f64>,
    /// Ascending order `[a_0, a_1, ...]` for display spinboxes.
    pub coefficients_ascending: Vec<f64>,
    pub reference_channels: Vec<f64>,
    pub reference_energies: Vec<f64>,
    pub residuals: Vec<CalibrationResidualDto>,
    pub max_abs_residual_kev: f64,
    pub preview_x_kev: Vec<f64>,
    #[serde(default)]
    pub used_odr: bool,
    #[serde(default)]
    pub confidence_band: Option<ConfidenceBandDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyEnergyCalibrationRequestDto {
    /// `"spectrum"` or `"instrument"` (or `"both"`).
    pub target: String,
    pub spectrum_name: String,
    pub instrument_name: Option<String>,
    pub degree: Option<u32>,
    pub coefficients: Vec<f64>,
    #[serde(default)]
    pub reference_channels: Vec<f64>,
    #[serde(default)]
    pub reference_energies: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatchEntryDto {
    pub category: String,
    pub field: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSummaryDto {
    pub name: String,
    pub display_name: String,
    pub variant: String,
    pub active: bool,
}
