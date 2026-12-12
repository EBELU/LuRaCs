//! Intrinsic Efficiency Calibration Window.
//!
//! Ported from `luracs/gui/windows/calc_efficiency_window/`.

use std::collections::{HashMap, HashSet};
use std::f64::consts::{LN_2, PI};

use crate::gui::widgets::table_sort::{SortDir, SortState, cmp_opt_f64, cmp_str_ci};
use crate::theme_egui::ResolvedPlotColorsExt;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::NuclideId;
use jiff::{SignedDuration, ZonedDateTime};
use luracs_domain::datetime;
use rsplot::{Marker, Plot1D, YAxis};
use serde::{Deserialize, Serialize};

use luracs_core::{ConfidenceBand, IoManager, SpectrumManager, fit_efficiency_curve_with_band};
use luracs_domain::CountField;
use luracs_numerics::EfficiencySignature;
use luracs_numerics::calibration::physics_models::efficiency::lookup as lookup_efficiency;

// ---------------------------------------------------------------------------
// Units & Formatting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeUnit {
    Us,
    Ms,
    S,
    Min,
    H,
    D,
    Yr,
}

impl TimeUnit {
    pub const ALL: [Self; 7] = [
        Self::Us,
        Self::Ms,
        Self::S,
        Self::Min,
        Self::H,
        Self::D,
        Self::Yr,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Us => "us",
            Self::Ms => "ms",
            Self::S => "s",
            Self::Min => "min",
            Self::H => "h",
            Self::D => "d",
            Self::Yr => "yr",
        }
    }

    #[must_use]
    pub const fn seconds(self) -> f64 {
        match self {
            Self::Us => 1e-6,
            Self::Ms => 1e-3,
            Self::S => 1.0,
            Self::Min => 60.0,
            Self::H => 3600.0,
            Self::D => 86_400.0,
            Self::Yr => 86_400.0 * 365.24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityUnit {
    Bq,
    KBq,
    MBq,
    GBq,
    TBq,
    Ci,
    MCi,
    UCi,
    NCi,
}

impl ActivityUnit {
    pub const ALL: [Self; 9] = [
        Self::Bq,
        Self::KBq,
        Self::MBq,
        Self::GBq,
        Self::TBq,
        Self::Ci,
        Self::MCi,
        Self::UCi,
        Self::NCi,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bq => "Bq",
            Self::KBq => "kBq",
            Self::MBq => "MBq",
            Self::GBq => "GBq",
            Self::TBq => "TBq",
            Self::Ci => "Ci",
            Self::MCi => "mCi",
            Self::UCi => "uCi",
            Self::NCi => "nCi",
        }
    }

    #[must_use]
    pub const fn bq(self) -> f64 {
        match self {
            Self::Bq => 1.0,
            Self::KBq => 1e3,
            Self::MBq => 1e6,
            Self::GBq => 1e9,
            Self::TBq => 1e12,
            Self::Ci => 3.7e10,
            Self::MCi => 3.7e7,
            Self::UCi => 3.7e4,
            Self::NCi => 3.7e1,
        }
    }
}

#[must_use]
pub fn format_duration_unit(seconds: f64) -> (f64, TimeUnit) {
    if seconds == 0.0 {
        return (0.0, TimeUnit::S);
    }
    let abs_s = seconds.abs();
    for unit in [
        TimeUnit::Yr,
        TimeUnit::D,
        TimeUnit::H,
        TimeUnit::Min,
        TimeUnit::S,
        TimeUnit::Ms,
        TimeUnit::Us,
    ] {
        if abs_s >= unit.seconds() {
            return (seconds / unit.seconds(), unit);
        }
    }
    (seconds / TimeUnit::Us.seconds(), TimeUnit::Us)
}

#[must_use]
pub fn format_activity_unit(activity_bq: f64, uncert_bq: f64) -> (f64, f64, ActivityUnit) {
    if activity_bq == 0.0 {
        return (0.0, 0.0, ActivityUnit::Bq);
    }
    let abs_a = activity_bq.abs();
    for unit in [
        ActivityUnit::TBq,
        ActivityUnit::GBq,
        ActivityUnit::MBq,
        ActivityUnit::KBq,
        ActivityUnit::Bq,
    ] {
        if abs_a >= unit.bq() {
            return (activity_bq / unit.bq(), uncert_bq / unit.bq(), unit);
        }
    }
    (activity_bq, uncert_bq, ActivityUnit::Bq)
}

/// Format a duration in seconds like Python's `str(timedelta(seconds=...))`.
#[must_use]
pub fn format_timedelta_hms(total_seconds: i64) -> String {
    let neg = total_seconds < 0;
    let abs_s = total_seconds.unsigned_abs();
    let days = abs_s / 86_400;
    let rem = abs_s % 86_400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let secs = rem % 60;
    let sign = if neg { "-" } else { "" };
    if days == 1 {
        format!("{sign}1 day, {hours}:{mins:02}:{secs:02}")
    } else if days > 1 {
        format!("{sign}{days} days, {hours}:{mins:02}:{secs:02}")
    } else {
        format!("{sign}{hours}:{mins:02}:{secs:02}")
    }
}

// ---------------------------------------------------------------------------
// Python-compatible ISO-8601 DateTime Serde
// ---------------------------------------------------------------------------

/// Parse a user-typed or serialized date-time. Explicit offsets/zones are preserved;
/// zone-less text (`2026-01-02 03:04:05`) is interpreted in the system time zone.
fn parse_datetime_local(s: &str) -> Option<ZonedDateTime> {
    datetime::parse_local(s)
}

mod python_iso_datetime {
    use jiff::ZonedDateTime;
    use luracs_domain::datetime;
    use serde::{self, Deserialize, Deserializer, Serializer};

    use super::parse_datetime_local;

    /// Written as RFC 3339 with a numeric offset (Python `datetime.fromisoformat` compatible).
    pub fn serialize<S>(dt: &ZonedDateTime, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&datetime::to_rfc3339(dt))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<ZonedDateTime, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        parse_datetime_local(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid ISO-8601 datetime: {s:?}")))
    }
}

// ---------------------------------------------------------------------------
// Source & Physics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EfficiencySource {
    pub name: String,
    pub nuclide: String,
    pub spectrum: String,
    pub half_life_s: f64,
    #[serde(rename = "ref_activity_Bq")]
    pub ref_activity_bq: f64,
    #[serde(rename = "ref_activity_uncert_Bq")]
    pub ref_activity_uncert_bq: f64,
    #[serde(with = "python_iso_datetime")]
    pub calibration_time: ZonedDateTime,
    #[serde(with = "python_iso_datetime")]
    pub measurement_start: ZonedDateTime,
    #[serde(with = "python_iso_datetime")]
    pub measurement_end: ZonedDateTime,
    pub distance_cm: f64,
    pub distance_uncert_cm: f64,
    pub solid_angle: f64,
    pub solid_angle_uncert: f64,
    pub measurement_decay_compensate: bool,
    pub manual_solid_angle: bool,
}

impl Default for EfficiencySource {
    fn default() -> Self {
        let now = datetime::now();
        Self {
            name: "Unused".to_string(),
            nuclide: "Other".to_string(),
            spectrum: "None".to_string(),
            half_life_s: 0.0,
            ref_activity_bq: 0.0,
            ref_activity_uncert_bq: 0.0,
            calibration_time: now.clone(),
            measurement_start: now.clone(),
            measurement_end: now,
            distance_cm: 0.0,
            distance_uncert_cm: 0.0,
            solid_angle: 0.0,
            solid_angle_uncert: 0.0,
            measurement_decay_compensate: true,
            manual_solid_angle: false,
        }
    }
}

impl EfficiencySource {
    /// Display label matching Python's `QListWidget` and per-row `QComboBox`:
    /// `"Source 0"` when nuclide is `"Other"`, otherwise `"Source 0 - [Cs-137]"`.
    #[must_use]
    pub fn display_label(&self) -> String {
        if self.nuclide == "Other" || self.nuclide.is_empty() {
            self.name.clone()
        } else {
            format!("{} - [{}]", self.name, self.nuclide)
        }
    }
}

#[derive(Debug, Clone)]
struct SourceUiDraft {
    name: String,
    nuclide: String,
    spectrum: String,
    half_life_val: f64,
    half_life_unit: TimeUnit,
    activity_val: f64,
    activity_uncert: f64,
    activity_unit: ActivityUnit,
    calibration_str: String,
    meas_start_str: String,
    meas_end_str: String,
    distance_cm: f64,
    distance_uncert_cm: f64,
    solid_angle: f64,
    solid_angle_uncert: f64,
    measurement_decay_compensate: bool,
    manual_solid_angle: bool,
}

impl SourceUiDraft {
    fn from_source(src: &EfficiencySource) -> Self {
        let (hl_v, hl_u) = format_duration_unit(src.half_life_s);
        let (act_v, act_s, act_u) =
            format_activity_unit(src.ref_activity_bq, src.ref_activity_uncert_bq);
        Self {
            name: src.name.clone(),
            nuclide: src.nuclide.clone(),
            spectrum: src.spectrum.clone(),
            half_life_val: hl_v,
            half_life_unit: hl_u,
            activity_val: act_v,
            activity_uncert: act_s,
            activity_unit: act_u,
            calibration_str: datetime::to_local_string(&src.calibration_time),
            meas_start_str: datetime::to_local_string(&src.measurement_start),
            meas_end_str: datetime::to_local_string(&src.measurement_end),
            distance_cm: src.distance_cm,
            distance_uncert_cm: src.distance_uncert_cm,
            solid_angle: src.solid_angle,
            solid_angle_uncert: src.solid_angle_uncert,
            measurement_decay_compensate: src.measurement_decay_compensate,
            manual_solid_angle: src.manual_solid_angle,
        }
    }

    fn to_source(&self, fallback: &EfficiencySource) -> EfficiencySource {
        EfficiencySource {
            name: self.name.clone(),
            nuclide: self.nuclide.clone(),
            spectrum: self.spectrum.clone(),
            half_life_s: self.half_life_val * self.half_life_unit.seconds(),
            ref_activity_bq: self.activity_val * self.activity_unit.bq(),
            ref_activity_uncert_bq: self.activity_uncert * self.activity_unit.bq(),
            calibration_time: parse_datetime_local(&self.calibration_str)
                .unwrap_or_else(|| fallback.calibration_time.clone()),
            measurement_start: parse_datetime_local(&self.meas_start_str)
                .unwrap_or_else(|| fallback.measurement_start.clone()),
            measurement_end: parse_datetime_local(&self.meas_end_str)
                .unwrap_or_else(|| fallback.measurement_end.clone()),
            distance_cm: self.distance_cm,
            distance_uncert_cm: self.distance_uncert_cm,
            solid_angle: self.solid_angle,
            solid_angle_uncert: self.solid_angle_uncert,
            measurement_decay_compensate: self.measurement_decay_compensate,
            manual_solid_angle: self.manual_solid_angle,
        }
    }

    fn apply_spectrum_timestamps(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(spect) = spectrum_manager.spectrum_registry.get(&self.spectrum) else {
            return;
        };
        let Some(fg) = spect.foreground.as_ref() else {
            return;
        };
        let duration = fg
            .real_time
            .filter(|&v| v > 0.0 && v.is_finite())
            .unwrap_or(fg.live_time);
        if duration <= 0.0 || !duration.is_finite() {
            return;
        }
        let dur_ms = (duration * 1000.0).round() as i64;
        let delta = SignedDuration::from_millis(dur_ms);
        let (start, end) = match (&fg.start_date, &fg.end_date) {
            (None, None) => return,
            (None, Some(e)) => (
                e.checked_sub(delta).unwrap_or_else(|_| e.clone()),
                e.clone(),
            ),
            (Some(s), None) => (
                s.clone(),
                s.checked_add(delta).unwrap_or_else(|_| s.clone()),
            ),
            (Some(s), Some(e)) => (s.clone(), e.clone()),
        };
        self.meas_start_str = datetime::to_local_string(&start);
        self.meas_end_str = datetime::to_local_string(&end);
    }

    fn recompute_auto_solid_angle(&mut self, detector_area_cm2: f64, detector_area_unc_cm2: f64) {
        if self.manual_solid_angle || detector_area_cm2 <= 0.0 || self.distance_cm <= 0.0 {
            return;
        }
        let (omega, omega_u) = compute_solid_angle(
            detector_area_cm2,
            detector_area_unc_cm2,
            self.distance_cm,
            self.distance_uncert_cm,
        );
        self.solid_angle = omega;
        self.solid_angle_uncert = omega_u;
    }

    fn measurement_duration_text(&self) -> String {
        match (
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) {
            (Some(s), Some(e)) => format_timedelta_hms(e.duration_since(&s).as_secs()),
            _ => String::new(),
        }
    }

    fn live_activity_texts(&self) -> (String, String) {
        let hl = self.half_life_val * self.half_life_unit.seconds();
        if hl <= 0.0 || !hl.is_finite() {
            return (String::new(), String::new());
        }
        let (Some(cal), Some(start), Some(end)) = (
            parse_datetime_local(&self.calibration_str),
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) else {
            return (String::new(), String::new());
        };
        let a0 = self.activity_val * self.activity_unit.bq();
        let a0_u = self.activity_uncert * self.activity_unit.bq();
        let dt_calib_s = start.duration_since(&cal).as_secs() as f64;
        let dt_meas_s = end.duration_since(&start).as_secs() as f64;

        let (a_start, a_start_u) = decay_corrected_activity(a0, a0_u, hl, dt_calib_s);
        let (fs, fs_u, su) = format_activity_unit(a_start, a_start_u);
        let start_txt = format!("{fs:.4}±{fs_u:.4} {}", su.label());

        let end_txt = if self.measurement_decay_compensate {
            let (a_end, a_end_u) = decay_corrected_activity(a_start, a_start_u, hl, dt_meas_s);
            let (fe, fe_u, eu) = format_activity_unit(a_end, a_end_u);
            format!("{fe:.4}±{fe_u:.4} {}", eu.label())
        } else {
            start_txt.clone()
        };
        (start_txt, end_txt)
    }
}

#[must_use]
pub fn decay_corrected_activity(
    a0_bq: f64,
    a0_uncert_bq: f64,
    half_life_s: f64,
    elapsed_s: f64,
) -> (f64, f64) {
    if half_life_s <= 0.0 || !half_life_s.is_finite() {
        return (a0_bq, a0_uncert_bq);
    }
    let factor = (-elapsed_s / half_life_s).exp2();
    (a0_bq * factor, a0_uncert_bq * factor)
}

#[must_use]
pub fn number_of_decays(
    a_start_bq: f64,
    a_start_unc_bq: f64,
    half_life_s: f64,
    duration_s: f64,
) -> (f64, f64) {
    if duration_s <= 0.0 {
        return (0.0, 0.0);
    }
    if half_life_s <= 0.0 || !half_life_s.is_finite() {
        return (a_start_bq * duration_s, a_start_unc_bq * duration_s);
    }
    let factor = (half_life_s / LN_2) * (1.0 - (-duration_s / half_life_s).exp2());
    (a_start_bq * factor, a_start_unc_bq * factor)
}

#[must_use]
pub fn compute_solid_angle(
    area_cm2: f64,
    area_unc_cm2: f64,
    distance_cm: f64,
    distance_unc_cm: f64,
) -> (f64, f64) {
    if distance_cm <= 0.0 || area_cm2 <= 0.0 {
        return (0.0, 0.0);
    }
    let omega = area_cm2 / (4.0 * PI * distance_cm * distance_cm);
    let rel_area = area_unc_cm2 / area_cm2;
    let rel_dist = 2.0 * distance_unc_cm / distance_cm;
    let rel_unc = rel_area.hypot(rel_dist);
    (omega, omega * rel_unc)
}

/// Calculate intrinsic peak efficiency and its 1-sigma uncertainty, matching
/// Python's `luracs.gui.windows.calc_efficiency_window.helpers.calculate_efficiency`:
///
/// `int_eff = (cps * measurement_duration_s) / (solid_angle * yield_frac * decays_during_measurement)`
///
/// where `cps` is net peak counts per live second (`CountField::N` with `cps = true`),
/// so `cps * measurement_duration_s` accounts for dead time when `real_time != live_time`.
pub fn compute_point_efficiency(
    source: &EfficiencySource,
    detector_area_cm2: f64,
    detector_area_unc_cm2: f64,
    cps: f64,
    cps_uncert: f64,
    yield_frac: f64,
    yield_uncert: f64,
) -> Result<(f64, f64), String> {
    if source.ref_activity_bq <= 0.0 || !source.ref_activity_bq.is_finite() {
        return Err(format!(
            "Invalid value for Activity (value={}, source={})",
            source.ref_activity_bq, source.name
        ));
    }
    if source.half_life_s <= 0.0 || !source.half_life_s.is_finite() {
        return Err(format!(
            "Invalid value for Half Life (value={}, source={})",
            source.half_life_s, source.name
        ));
    }
    if yield_frac <= 0.0 || !yield_frac.is_finite() {
        return Err(format!(
            "Invalid value for Emission Yield (value={yield_frac}, source={})",
            source.name
        ));
    }
    if cps <= 0.0 || !cps.is_finite() {
        return Err(format!(
            "Invalid value for CPS (value={cps}, source={})",
            source.name
        ));
    }

    let elapsed_s = source
        .measurement_start
        .duration_since(&source.calibration_time)
        .as_secs_f64();
    let (a_start, a_start_unc) = decay_corrected_activity(
        source.ref_activity_bq,
        source.ref_activity_uncert_bq,
        source.half_life_s,
        elapsed_s,
    );

    let duration_s = source
        .measurement_end
        .duration_since(&source.measurement_start)
        .as_secs_f64();
    if duration_s <= 0.0 || !duration_s.is_finite() {
        return Err(format!(
            "Invalid value for Measurement Duration (value={duration_s}, source={})",
            source.name
        ));
    }

    let (decays, decays_unc) = if source.measurement_decay_compensate {
        number_of_decays(a_start, a_start_unc, source.half_life_s, duration_s)
    } else {
        (a_start * duration_s, a_start_unc * duration_s)
    };
    if decays <= 0.0 || !decays.is_finite() {
        return Err("Expected decays <= 0".into());
    }

    let geom = if source.manual_solid_angle {
        (source.solid_angle, source.solid_angle_uncert)
    } else if source.distance_cm > 0.0 && detector_area_cm2 > 0.0 {
        compute_solid_angle(
            detector_area_cm2,
            detector_area_unc_cm2,
            source.distance_cm,
            source.distance_uncert_cm,
        )
    } else {
        (source.solid_angle, source.solid_angle_uncert)
    };
    if geom.0 <= 0.0 || !geom.0.is_finite() {
        return Err(format!(
            "Invalid value for Solid Angle (value={}, source={})",
            geom.0, source.name
        ));
    }

    let eff = (cps * duration_s) / (geom.0 * yield_frac * decays);
    let rel = (cps_uncert / cps)
        .hypot(decays_unc / decays)
        .hypot(yield_uncert / yield_frac)
        .hypot(geom.1 / geom.0);
    Ok((eff, eff * rel))
}

// ---------------------------------------------------------------------------
// Efficiency Window
// ---------------------------------------------------------------------------

fn nuclides_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (NuclideId::from_name(a), NuclideId::from_name(b)) {
        (Ok(na), Ok(nb)) => na == nb,
        _ => false,
    }
}

#[derive(Debug, Clone)]
struct PeakRow {
    tag: String,
    roi_alias: String,
    spectrum: String,
    has_fit: bool,
    has_emission: bool,
    display_cps: Option<f64>,
    net_cps: Option<f64>,
    net_cps_uncert: f64,
    yield_frac: f64,
    yield_uncert: f64,
    energy_kev: f64,
    nuclide: String,
}

impl PeakRow {
    const fn is_selectable(&self) -> bool {
        self.has_fit && self.has_emission
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffPeakCol {
    Source,
    Roi,
    Spectrum,
    Counts,
    Yield,
    Energy,
    Nuclide,
}

pub struct EfficiencyWindow {
    pub open: bool,
    sort: SortState<EffPeakCol>,
    needs_init: bool,
    source_num: usize,
    sources: Vec<EfficiencySource>,
    selected_source: Option<usize>,
    draft: Option<SourceUiDraft>,
    selected_peaks: HashSet<String>,
    /// Per-row source assignment (`peak.tag -> index into self.sources`), matching
    /// Python's per-row `QComboBox` in column 1 of `data_table`.
    peak_sources: HashMap<String, usize>,
    selected_instrument: String,
    detector_area_cm2: f64,
    detector_area_unc_cm2: f64,
    weighted_fit: bool,
    energies: Vec<f64>,
    efficiencies: Vec<(f64, f64)>,
    fit_params: Vec<f64>,
    fit_uncerts: Vec<f64>,
    fit_band: Option<ConfidenceBand>,
    status_msg: String,
    plot: Option<Plot1D>,
    import_slot: crate::gui::PendingFileSlot<Option<std::path::PathBuf>>,
    export_slot: crate::gui::PendingFileSlot<Option<std::path::PathBuf>>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl EfficiencyWindow {
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, 0x3001);
            plot.set_graph_x_label("Energy [keV]");
            plot.set_graph_y_label("Intrinsic Efficiency", YAxis::Left);
            plot
        });
        Self::with_plot(plot)
    }

    pub const fn open(&mut self) {
        self.open = true;
        self.needs_init = true;
    }

    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }

    pub fn render(
        &mut self,
        ui: &egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) {
        if !self.open {
            return;
        }

        let mut close_requested = false;
        let viewport_id = egui::ViewportId::from_hash_of("efficiency_window");
        let builder = egui::ViewportBuilder::default()
            .with_title("Efficiency Window")
            .with_inner_size([1280.0, 720.0])
            .with_resizable(false);

        ui.ctx()
            .show_viewport_immediate(viewport_id, builder, |ui, _class| {
                if ui.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    if self.render_contents(ui, spectrum_manager, io_manager) {
                        close_requested = true;
                    }
                });
            });

        if close_requested {
            self.open = false;
        }
    }

    /// Render the window body. Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) -> bool {
        let peaks = Self::collect_peaks(spectrum_manager);
        let mut generic_instruments = io_manager.generic_instrument_library.get_instrument_names();
        generic_instruments.sort();
        let mut unique_instruments = io_manager.unique_instrument_library.get_instrument_names();
        unique_instruments.sort();

        if self.needs_init {
            self.needs_init = false;
            self.init_on_open(
                spectrum_manager,
                &peaks,
                &generic_instruments,
                &unique_instruments,
            );
        }

        self.sync_draft_to_selected();

        let mut nuclides = vec!["Other".to_string()];
        nuclides.extend(spectrum_manager.nuclide_library.sorted_nuclide_names(false));
        let spectra: Vec<String> = std::iter::once("None".to_string())
            .chain(spectrum_manager.spectrum_registry.keys().cloned())
            .collect();

        if self.selected_instrument.is_empty()
            && let Some(first) = generic_instruments
                .first()
                .or_else(|| unique_instruments.first())
        {
            self.selected_instrument = first.clone();
        }

        self.poll_json_dialogs(spectrum_manager);

        let mut close_clicked = false;
        egui::ScrollArea::vertical()
            .id_salt("eff_window_main_scroll")
            .show(ui, |ui| {
                self.render_peaks_table(ui, &peaks);
                ui.separator();
                self.render_sources_toolbar(ui);
                self.render_sources_panel(ui, spectrum_manager, &nuclides, &spectra);
                ui.separator();
                self.render_instrument_and_calc(
                    ui,
                    &generic_instruments,
                    &unique_instruments,
                    &peaks,
                );

                ui.allocate_ui(egui::vec2(ui.available_width(), 220.0), |ui| {
                    if let Some(plot) = &mut self.plot {
                        plot.show(ui);
                    }
                });

                ui.separator();
                close_clicked = self.render_bottom_buttons(ui, io_manager);
            });
        close_clicked
    }

    fn with_plot(plot: Option<Plot1D>) -> Self {
        Self {
            open: false,
            sort: SortState::new(EffPeakCol::Energy, SortDir::Asc),
            needs_init: true,
            source_num: 0,
            sources: Vec::new(),
            selected_source: None,
            draft: None,
            selected_peaks: HashSet::new(),
            peak_sources: HashMap::new(),
            selected_instrument: String::new(),
            detector_area_cm2: 1.0,
            detector_area_unc_cm2: 0.05,
            weighted_fit: true,
            energies: Vec::new(),
            efficiencies: Vec::new(),
            fit_params: Vec::new(),
            fit_uncerts: Vec::new(),
            fit_band: None,
            status_msg: String::new(),
            plot,
            import_slot: crate::gui::PendingFileSlot::default(),
            export_slot: crate::gui::PendingFileSlot::default(),
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    fn init_on_open(
        &mut self,
        spectrum_manager: &SpectrumManager,
        peaks: &[PeakRow],
        generic_instruments: &[String],
        unique_instruments: &[String],
    ) {
        // Default-check all peaks with both a fit and an emission (matching Python's set_data_table).
        self.selected_peaks.clear();
        for row in peaks {
            if row.is_selectable() {
                self.selected_peaks.insert(row.tag.clone());
            }
        }

        // Auto-select instrument from loaded spectra (matching Python's set_instrument_combo).
        for spec in spectrum_manager.spectrum_registry.values() {
            if let Some(instr) = &spec.instrument
                && (unique_instruments.contains(&instr.name)
                    || generic_instruments.contains(&instr.name))
            {
                self.selected_instrument = instr.name.clone();
            }
        }
        if self.selected_instrument.is_empty()
            && let Some(first) = generic_instruments
                .first()
                .or_else(|| unique_instruments.first())
        {
            self.selected_instrument = first.clone();
        }

        self.auto_assign_sources(spectrum_manager, peaks);
    }

    /// Port of Python's `auto_assign_sources()`: creates one `EfficiencySource` per
    /// `(spectrum, parent_nuclide)` found across loaded ROIs (when present in
    /// `NuclideLibrary`) and assigns matching peak rows' source selectors.
    fn auto_assign_sources(&mut self, spectrum_manager: &SpectrumManager, peaks: &[PeakRow]) {
        if spectrum_manager.spectrum_registry.len() == self.sources.len()
            && !self.sources.is_empty()
        {
            return;
        }

        let mut spec_names: Vec<String> =
            spectrum_manager.spectrum_registry.keys().cloned().collect();
        spec_names.sort();

        for spect_name in spec_names {
            let Some(spec) = spectrum_manager.spectrum_registry.get(&spect_name) else {
                continue;
            };
            let mut found_nuclides: Vec<String> = Vec::new();
            for roi in spec.rois.values() {
                if let Some(em) = &roi.emission
                    && let Some(parent) = em.parent_nuclide
                {
                    let name = parent.to_name();
                    if !found_nuclides.contains(&name) {
                        found_nuclides.push(name);
                    }
                }
            }
            found_nuclides.sort();

            for nuc_name in found_nuclides {
                let Some(nuclide) = spectrum_manager
                    .nuclide_library
                    .get_nuclide_by_name(&nuc_name)
                else {
                    continue;
                };

                let existing_idx = self.sources.iter().position(|s| {
                    s.spectrum == spect_name && nuclides_match(&s.nuclide, &nuc_name)
                });

                let src_idx = existing_idx.unwrap_or_else(|| {
                    let mut src = EfficiencySource {
                        nuclide: nuc_name.clone(),
                        spectrum: spect_name.clone(),
                        half_life_s: nuclide.half_life_s.value.mean(),
                        ..EfficiencySource::default()
                    };
                    let mut draft = SourceUiDraft::from_source(&src);
                    draft.apply_spectrum_timestamps(spectrum_manager);
                    src = draft.to_source(&src);
                    self.add_source(Some(src), spectrum_manager)
                });

                for row in peaks {
                    if row.has_emission
                        && row.spectrum == spect_name
                        && nuclides_match(&row.nuclide, &nuc_name)
                    {
                        self.peak_sources.insert(row.tag.clone(), src_idx);
                    }
                }
            }
        }
    }

    fn add_source(
        &mut self,
        source: Option<EfficiencySource>,
        spectrum_manager: &SpectrumManager,
    ) -> usize {
        self.sync_draft_to_selected();
        let name = format!("Source {}", self.source_num);
        self.source_num += 1;

        let mut new_source = match source {
            Some(mut s) => {
                s.name = name;
                s
            }
            None => EfficiencySource {
                name,
                ..EfficiencySource::default()
            },
        };

        if new_source.half_life_s <= 0.0
            && new_source.nuclide != "Other"
            && let Some(nuc) = spectrum_manager
                .nuclide_library
                .get_nuclide_by_name(&new_source.nuclide)
        {
            let hl = nuc.half_life_s.value.mean();
            if hl.is_finite() && hl > 0.0 {
                new_source.half_life_s = hl;
            }
        }

        let mut draft = SourceUiDraft::from_source(&new_source);
        draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
        new_source = draft.to_source(&new_source);

        self.sources.push(new_source);
        let idx = self.sources.len() - 1;
        self.selected_source = Some(idx);
        self.draft = Some(draft);
        idx
    }

    fn remove_selected_source(&mut self) {
        let Some(idx) = self.selected_source else {
            return;
        };
        if idx >= self.sources.len() {
            return;
        }
        self.sources.remove(idx);

        // Remap or clear per-row source assignments referencing the removed index.
        self.peak_sources.retain(|_, v| *v != idx);
        for v in self.peak_sources.values_mut() {
            if *v > idx {
                *v -= 1;
            }
        }

        if self.sources.is_empty() {
            self.selected_source = None;
            self.draft = None;
        } else {
            let next = idx.min(self.sources.len() - 1);
            self.selected_source = Some(next);
            self.draft = self.sources.get(next).map(SourceUiDraft::from_source);
        }
    }

    fn collect_peaks(spectrum_manager: &SpectrumManager) -> Vec<PeakRow> {
        let mut out = Vec::new();
        for (spec_name, spec) in &spectrum_manager.spectrum_registry {
            for roi in spec.rois.values() {
                let has_fit = roi.fit.is_some();
                let has_emission = roi.emission.is_some();
                let (nuclide, energy_kev, yield_frac, yield_uncert) =
                    roi.emission.as_ref().map_or_else(
                        || {
                            let energy = roi
                                .get_count_data(CountField::Mu, false)
                                .filter(|v| v.is_finite())
                                .unwrap_or(0.5 * (roi.roi_bound.0 + roi.roi_bound.1));
                            ("None".to_string(), energy, 0.0, 0.0)
                        },
                        |em| {
                            let nuc = em
                                .parent_nuclide
                                .map_or_else(|| "Other".to_string(), |n| n.to_name());
                            let energy = em.energy_kev.as_ref().map_or(0.0, |q| q.value.mean());
                            let (yf, yu) = em.intensity_percent.as_ref().map_or((0.0, 0.0), |q| {
                                (q.value.mean() / 100.0, q.value.std_dev() / 100.0)
                            });
                            (nuc, energy, yf, yu)
                        },
                    );

                let display_cps = roi
                    .get_count_data(CountField::PeakArea, true)
                    .filter(|v| v.is_finite());

                let net_cps = roi
                    .get_count_data(CountField::N, true)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        roi.get_count_data(CountField::PeakArea, true)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    });

                let net_cps_uncert = roi
                    .get_count_data(CountField::NErr, true)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        roi.get_count_data(CountField::PeakAreaErr, true)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or_else(|| {
                        let lt = roi.live_time.max(1e-9);
                        net_cps.map_or(0.0, |c| (c * lt).max(1.0).sqrt() / lt)
                    });

                let spectrum = if roi.spectrum.is_empty() {
                    spec_name.clone()
                } else {
                    roi.spectrum.clone()
                };

                out.push(PeakRow {
                    tag: format!("{spectrum}::{}", roi.tag),
                    roi_alias: roi.alias.clone(),
                    spectrum,
                    has_fit,
                    has_emission,
                    display_cps,
                    net_cps,
                    net_cps_uncert,
                    yield_frac,
                    yield_uncert,
                    energy_kev,
                    nuclide,
                });
            }
        }
        out.sort_by(|a, b| {
            a.spectrum
                .cmp(&b.spectrum)
                .then_with(|| a.energy_kev.total_cmp(&b.energy_kev))
                .then_with(|| a.tag.cmp(&b.tag))
        });
        out
    }

    fn sync_draft_to_selected(&mut self) {
        if let (Some(idx), Some(draft)) = (self.selected_source, &self.draft)
            && let Some(slot) = self.sources.get_mut(idx)
        {
            *slot = draft.to_source(slot);
        }
    }

    fn recompute_all_auto_solid_angles(&mut self) {
        if let Some(d) = &mut self.draft {
            d.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
        }
        for src in &mut self.sources {
            if !src.manual_solid_angle && self.detector_area_cm2 > 0.0 && src.distance_cm > 0.0 {
                let (omega, omega_u) = compute_solid_angle(
                    self.detector_area_cm2,
                    self.detector_area_unc_cm2,
                    src.distance_cm,
                    src.distance_uncert_cm,
                );
                src.solid_angle = omega;
                src.solid_angle_uncert = omega_u;
            }
        }
    }

    fn resolve_source_for_peak(&self, row: &PeakRow) -> Option<&EfficiencySource> {
        if let Some(&idx) = self.peak_sources.get(&row.tag)
            && let Some(src) = self.sources.get(idx)
        {
            return Some(src);
        }
        self.sources.iter().find(|s| {
            nuclides_match(&s.nuclide, &row.nuclide)
                && (s.spectrum == "None" || s.spectrum == row.spectrum)
        })
    }

    fn calculate(&mut self, peaks: &[PeakRow]) {
        self.sync_draft_to_selected();
        self.recompute_all_auto_solid_angles();
        self.energies.clear();
        self.efficiencies.clear();
        self.fit_params.clear();
        self.fit_uncerts.clear();

        let mut first_skip: Option<String> = None;
        for row in peaks {
            if !self.selected_peaks.contains(&row.tag) || !row.is_selectable() {
                continue;
            }
            let Some(src) = self.resolve_source_for_peak(row) else {
                first_skip.get_or_insert_with(|| {
                    format!("no matching source for {} ({})", row.roi_alias, row.nuclide)
                });
                continue;
            };
            let Some(cps) = row.net_cps else {
                first_skip.get_or_insert_with(|| format!("{}: missing net CPS", row.roi_alias));
                continue;
            };
            match compute_point_efficiency(
                src,
                self.detector_area_cm2,
                self.detector_area_unc_cm2,
                cps,
                row.net_cps_uncert,
                row.yield_frac,
                row.yield_uncert,
            ) {
                Ok((eff, unc)) if eff.is_finite() && eff > 0.0 => {
                    self.energies.push(row.energy_kev);
                    self.efficiencies.push((eff, unc.max(1e-12)));
                }
                Ok(_) => {
                    first_skip.get_or_insert_with(|| {
                        format!("non-positive efficiency for {}", row.roi_alias)
                    });
                }
                Err(e) => {
                    first_skip.get_or_insert_with(|| format!("{}: {e}", row.roi_alias));
                }
            }
        }

        if self.efficiencies.len() < 4 {
            self.status_msg = first_skip.map_or_else(
                || {
                    format!(
                        "Calculated {} points (need >= 4 points to fit exp_polynomial).",
                        self.efficiencies.len()
                    )
                },
                |reason| {
                    format!(
                        "Calculated {} points (need >= 4 points to fit exp_polynomial; skipped: {reason}).",
                        self.efficiencies.len()
                    )
                },
            );
            self.rebuild_plot();
            return;
        }

        let ydata: Vec<f64> = self.efficiencies.iter().map(|(e, _)| *e).collect();
        let sigmas: Vec<f64> = self.efficiencies.iter().map(|(_, s)| *s).collect();
        let max_e = self.energies.iter().copied().fold(100.0_f64, f64::max);
        let n_curve = 1000usize;
        let e_hi = max_e + 500.0;
        let xs: Vec<f64> = (0..n_curve)
            .map(|i| 25.0 + (i as f64) * (e_hi - 25.0) / ((n_curve - 1) as f64))
            .collect();
        let fit_res = fit_efficiency_curve_with_band(
            EfficiencySignature::ExpPoly,
            &self.energies,
            &ydata,
            self.weighted_fit.then_some(sigmas.as_slice()),
            Some(&xs),
            0.95,
        );
        match fit_res {
            Ok(res) => {
                self.fit_params = res.params;
                self.fit_uncerts = res.param_errs;
                self.fit_band = res.confidence_band;
                self.status_msg = format!(
                    "Fitted {} points (chi2 = {:.4}).",
                    self.efficiencies.len(),
                    res.chisq
                );
                tracing::info!(
                    points = self.efficiencies.len(),
                    weighted = self.weighted_fit,
                    chisq = res.chisq,
                    params = ?self.fit_params,
                    uncertainties = ?self.fit_uncerts,
                    "Efficiency curve fitted"
                );
            }
            Err(e) => {
                self.fit_band = None;
                tracing::warn!(error = ?e, points = self.efficiencies.len(), "Efficiency fit failed");
                self.status_msg = format!("Efficiency fit failed: {e:?}");
            }
        }
        self.rebuild_plot();
    }

    fn rebuild_plot(&mut self) {
        let Some(plot) = &mut self.plot else {
            return;
        };
        plot.clear();
        if self.energies.is_empty() {
            return;
        }
        let ys: Vec<f64> = self.efficiencies.iter().map(|(y, _)| *y).collect();
        let max_e = self.energies.iter().copied().fold(100.0_f64, f64::max);

        for (&x, &y) in self.energies.iter().zip(ys.iter()) {
            let mut m = Marker::point(x, y);
            m.color = Color32::from_rgb(80, 200, 255);
            plot.add_marker_data(&m);
        }

        if self.fit_params.len() == 4 {
            let eval_fn = lookup_efficiency(EfficiencySignature::ExpPoly);
            let n_curve = 1000usize;
            let e_hi = max_e + 500.0;
            let xs: Vec<f64> = (0..n_curve)
                .map(|i| 25.0 + (i as f64) * (e_hi - 25.0) / ((n_curve - 1) as f64))
                .collect();
            let fy: Vec<f64> = xs
                .iter()
                .map(|&e| eval_fn(e, &self.fit_params).unwrap_or(0.0))
                .collect();
            plot.add_curve(&xs, &fy, Color32::from_rgb(255, 200, 60));
            if let Some(band) = &self.fit_band {
                let band_color = Color32::from_rgba_unmultiplied(255, 200, 60, 90);
                plot.add_curve(&band.x, &band.lower, band_color);
                plot.add_curve(&band.x, &band.upper, band_color);
            }
        }
        plot.set_auto_reset_zoom(true);
    }

    fn assign_to_instruments(&mut self, io_manager: &IoManager, include_all_of_model: bool) {
        if self.fit_params.len() != 4 {
            self.status_msg = "Calculate a valid 4-parameter fit first.".into();
            return;
        }
        let params: Vec<(f64, f64)> = self
            .fit_params
            .iter()
            .copied()
            .zip(
                self.fit_uncerts
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(0.0)),
            )
            .collect();

        let target_key = self.selected_instrument.clone();
        let count = crate::gui::windows::resolution::count_matching_instruments(
            io_manager,
            &target_key,
            include_all_of_model,
        );
        if count > 0 {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetInstrumentEfficiency {
                    instrument_name: target_key,
                    include_all_of_model,
                    params,
                    energies: self.energies.clone(),
                    efficiencies: self.efficiencies.clone(),
                });
        }
        self.status_msg = format!("Assigned efficiency curve to {count} instrument(s).");
    }

    fn poll_json_dialogs(&mut self, spectrum_manager: &SpectrumManager) {
        if let Some(Some(path)) = self.import_slot.take_ready() {
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    serde_json::from_str::<Vec<EfficiencySource>>(&s).map_err(|e| e.to_string())
                }) {
                Ok(loaded) if !loaded.is_empty() => {
                    let count = loaded.len();
                    for s in loaded {
                        self.add_source(Some(s), spectrum_manager);
                    }
                    tracing::info!(path = %path.display(), count, "Loaded efficiency sources");
                    self.status_msg = format!("Loaded {count} source(s) from {}", path.display());
                }
                Ok(_) => self.status_msg = "JSON contained no sources.".into(),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to load efficiency sources");
                    self.status_msg = format!("Load failed: {e}");
                }
            }
        }
        if let Some(Some(path)) = self.export_slot.take_ready() {
            self.sync_draft_to_selected();
            if self.sources.is_empty() {
                self.status_msg = "No sources to export.".into();
                return;
            }
            match serde_json::to_string_pretty(&self.sources)
                .map_err(|e| e.to_string())
                .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
            {
                Ok(()) => {
                    tracing::info!(path = %path.display(), count = self.sources.len(), "Saved efficiency sources");
                    self.status_msg = format!("Saved {}", path.display());
                }
                Err(e) => {
                    tracing::error!(path = %path.display(), error = %e, "Failed to save efficiency sources");
                    self.status_msg = format!("Save failed: {e}");
                }
            }
        }
    }

    fn render_peaks_table(&mut self, ui: &mut egui::Ui, peaks: &[PeakRow]) {
        ui.label("Peaks:");
        let source_labels: Vec<String> = self
            .sources
            .iter()
            .map(EfficiencySource::display_label)
            .collect();

        let mut sorted: Vec<&PeakRow> = peaks.iter().collect();
        let sort = self.sort;
        let src_label_for = |row: &PeakRow| -> &str {
            let idx = self
                .peak_sources
                .get(&row.tag)
                .copied()
                .or_else(|| (!source_labels.is_empty()).then_some(0));
            idx.and_then(|i| source_labels.get(i))
                .map_or("", String::as_str)
        };
        sorted.sort_by(|a, b| {
            let ord = match sort.column {
                EffPeakCol::Source => cmp_str_ci(src_label_for(a), src_label_for(b), sort.dir),
                EffPeakCol::Roi => cmp_str_ci(&a.roi_alias, &b.roi_alias, sort.dir),
                EffPeakCol::Spectrum => cmp_str_ci(&a.spectrum, &b.spectrum, sort.dir),
                EffPeakCol::Counts => cmp_opt_f64(a.display_cps, b.display_cps, sort.dir),
                EffPeakCol::Yield => {
                    cmp_opt_f64(Some(a.yield_frac), Some(b.yield_frac), sort.dir)
                }
                EffPeakCol::Energy => {
                    cmp_opt_f64(Some(a.energy_kev), Some(b.energy_kev), sort.dir)
                }
                EffPeakCol::Nuclide => cmp_str_ci(&a.nuclide, &b.nuclide, sort.dir),
            };
            ord.then_with(|| a.tag.cmp(&b.tag))
        });

        egui::ScrollArea::vertical()
            .id_salt("eff_peaks_scroll")
            .max_height(140.0)
            .show(ui, |ui| {
                egui::Grid::new("eff_peaks_grid")
                    .striped(true)
                    .num_columns(8)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        ui.strong("");
                        self.sort.header(ui, EffPeakCol::Source, "Source");
                        self.sort.header(ui, EffPeakCol::Roi, "ROI");
                        self.sort.header(ui, EffPeakCol::Spectrum, "Spectrum");
                        self.sort.header(ui, EffPeakCol::Counts, "Counts");
                        self.sort.header(ui, EffPeakCol::Yield, "Yield");
                        self.sort.header(ui, EffPeakCol::Energy, "Energy");
                        self.sort.header(ui, EffPeakCol::Nuclide, "Nuclide");
                        ui.end_row();
                        for row in sorted {
                            let selectable = row.is_selectable();
                            let mut checked = selectable && self.selected_peaks.contains(&row.tag);
                            ui.add_enabled_ui(selectable, |ui| {
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked {
                                        self.selected_peaks.insert(row.tag.clone());
                                    } else {
                                        self.selected_peaks.remove(&row.tag);
                                    }
                                }
                            });

                            let current_src_idx = self.peak_sources.get(&row.tag).copied().or({
                                if source_labels.is_empty() {
                                    None
                                } else {
                                    Some(0)
                                }
                            });
                            let selected_text = current_src_idx
                                .and_then(|i| source_labels.get(i))
                                .map_or("—", String::as_str);
                            egui::ComboBox::from_id_salt(("eff_peak_src", &row.tag))
                                .selected_text(selected_text)
                                .show_ui(ui, |ui| {
                                    for (si, label) in source_labels.iter().enumerate() {
                                        let is_sel = current_src_idx == Some(si);
                                        if ui.selectable_label(is_sel, label).clicked() {
                                            self.peak_sources.insert(row.tag.clone(), si);
                                        }
                                    }
                                });

                            ui.label(&row.roi_alias);
                            ui.label(&row.spectrum);
                            if let Some(cps) = row.display_cps {
                                ui.label(format!("{cps:.3} CPS"));
                            } else {
                                ui.label("-");
                            }
                            if row.has_fit && row.has_emission {
                                ui.label(format!("{:.2} %", row.yield_frac * 100.0));
                                ui.label(format!("{:.2} keV", row.energy_kev));
                                ui.label(&row.nuclide);
                            } else {
                                ui.label("-");
                                ui.label("-");
                                ui.label("-");
                            }
                            ui.end_row();
                        }
                    });
            });
    }

    fn render_sources_toolbar(&mut self, ui: &mut egui::Ui) {
        let mut add_clicked = false;
        let mut remove_clicked = false;

        ui.horizontal(|ui| {
            if ui.button("Add Source").clicked() {
                add_clicked = true;
            }
            if ui.button("Remove Source").clicked() {
                remove_clicked = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("To JSON").clicked() {
                    if self.sources.is_empty() {
                        self.status_msg = "No sources to export.".into();
                    } else {
                        let dlg = rfd::FileDialog::new()
                            .add_filter("JSON", &["json"])
                            .set_file_name("sources.json");
                        self.export_slot.spawn(ui.ctx(), move || dlg.save_file());
                    }
                }
                if ui.button("From JSON").clicked() {
                    let dlg = rfd::FileDialog::new().add_filter("JSON", &["json"]);
                    self.import_slot.spawn(ui.ctx(), move || dlg.pick_file());
                }
            });
        });

        if add_clicked {
            self.sync_draft_to_selected();
            let name = format!("Source {}", self.source_num);
            self.source_num += 1;
            let mut src = EfficiencySource {
                name,
                ..EfficiencySource::default()
            };
            let mut draft = SourceUiDraft::from_source(&src);
            draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
            src = draft.to_source(&src);
            self.sources.push(src);
            self.selected_source = Some(self.sources.len() - 1);
            self.draft = Some(draft);
        }
        if remove_clicked {
            self.remove_selected_source();
        }
    }

    fn render_sources_panel(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
    ) {
        let area = self.detector_area_cm2;
        let area_unc = self.detector_area_unc_cm2;

        ui.horizontal_top(|ui| {
            ui.group(|ui| {
                ui.set_min_width(190.0);
                ui.set_max_width(220.0);
                ui.label("Sources:");
                let mut clicked_idx = None;
                for (i, src) in self.sources.iter().enumerate() {
                    let label = src.display_label();
                    if ui
                        .selectable_label(self.selected_source == Some(i), label)
                        .clicked()
                    {
                        clicked_idx = Some(i);
                    }
                }
                if let Some(i) = clicked_idx {
                    self.sync_draft_to_selected();
                    self.selected_source = Some(i);
                    self.draft = self.sources.get(i).map(SourceUiDraft::from_source);
                }
            });

            ui.group(|ui| {
                if let Some(d) = &mut self.draft {
                    Self::render_source_form(
                        ui,
                        d,
                        spectrum_manager,
                        nuclides,
                        spectra,
                        area,
                        area_unc,
                    );
                } else {
                    ui.add_enabled(
                        false,
                        egui::Label::new("Add or select a source to edit parameters."),
                    );
                }
            });
        });
    }

    fn render_source_form(
        ui: &mut egui::Ui,
        d: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
    ) {
        let (act_start_txt, act_end_txt) = d.live_activity_texts();
        let meas_dur_txt = d.measurement_duration_text();

        egui::Grid::new("eff_source_form")
            .num_columns(6)
            .spacing([8.0, 5.0])
            .show(ui, |ui| {
                // Row 1: Nuclide + Half Life
                ui.label("Nuclide:");
                let prev_nuc = d.nuclide.clone();
                egui::ComboBox::from_id_salt("eff_src_nuc")
                    .selected_text(&d.nuclide)
                    .show_ui(ui, |ui| {
                        for n in nuclides {
                            ui.selectable_value(&mut d.nuclide, n.clone(), n);
                        }
                    });
                if d.nuclide != prev_nuc {
                    if d.nuclide == "Other" {
                        d.half_life_val = 0.0;
                    } else if let Some(nuc) = spectrum_manager
                        .nuclide_library
                        .get_nuclide_by_name(&d.nuclide)
                    {
                        let hl = nuc.half_life_s.value.mean();
                        if hl.is_finite() && hl > 0.0 {
                            let (v, u) = format_duration_unit(hl);
                            d.half_life_val = v;
                            d.half_life_unit = u;
                        }
                    }
                }
                ui.label("Half Life:");
                ui.add(
                    egui::DragValue::new(&mut d.half_life_val)
                        .range(0.0..=1e14)
                        .speed(0.1),
                );
                egui::ComboBox::from_id_salt("eff_hl_u")
                    .width(55.0)
                    .selected_text(d.half_life_unit.label())
                    .show_ui(ui, |ui| {
                        for u in TimeUnit::ALL {
                            ui.selectable_value(&mut d.half_life_unit, u, u.label());
                        }
                    });
                ui.label("");
                ui.end_row();

                // Row 2: Ref Activity
                ui.label("Ref Activity:");
                ui.add(
                    egui::DragValue::new(&mut d.activity_val)
                        .range(0.0..=1e9)
                        .speed(1.0),
                );
                ui.horizontal(|ui| {
                    ui.label("±");
                    ui.add(
                        egui::DragValue::new(&mut d.activity_uncert)
                            .range(0.0..=1e9)
                            .speed(0.5),
                    );
                });
                egui::ComboBox::from_id_salt("eff_act_u")
                    .width(60.0)
                    .selected_text(d.activity_unit.label())
                    .show_ui(ui, |ui| {
                        for u in ActivityUnit::ALL {
                            ui.selectable_value(&mut d.activity_unit, u, u.label());
                        }
                    });
                ui.label("");
                ui.label("");
                ui.end_row();

                // Row 3: Spectrum + Measurement Duration
                ui.label("Spectrum:");
                let prev_spec = d.spectrum.clone();
                egui::ComboBox::from_id_salt("eff_src_spec")
                    .selected_text(&d.spectrum)
                    .show_ui(ui, |ui| {
                        for s in spectra {
                            ui.selectable_value(&mut d.spectrum, s.clone(), s);
                        }
                    });
                if d.spectrum != prev_spec {
                    d.apply_spectrum_timestamps(spectrum_manager);
                }
                ui.label("Measurement Duration:");
                let mut dur_ro = meas_dur_txt;
                ui.add_enabled(
                    false,
                    egui::TextEdit::singleline(&mut dur_ro).desired_width(130.0),
                );
                ui.label("");
                ui.label("");
                ui.end_row();

                // Row 4: Dates (Calibration, Measurement Start, Measurement End)
                ui.label("Calibration:");
                ui.add(egui::TextEdit::singleline(&mut d.calibration_str).desired_width(140.0));
                ui.label("Measurement Start:");
                ui.add(egui::TextEdit::singleline(&mut d.meas_start_str).desired_width(140.0));
                ui.label("Measurement End:");
                ui.add(egui::TextEdit::singleline(&mut d.meas_end_str).desired_width(140.0));
                ui.end_row();

                // Row 5: Decay Correction + Live Activity Start / Activity End
                ui.label("");
                ui.checkbox(&mut d.measurement_decay_compensate, "Decay Correction");
                ui.label("Activity Start:");
                let mut start_ro = act_start_txt;
                ui.add_enabled(
                    false,
                    egui::TextEdit::singleline(&mut start_ro).desired_width(140.0),
                );
                ui.label("Activity End:");
                let mut end_ro = act_end_txt;
                ui.add_enabled(
                    false,
                    egui::TextEdit::singleline(&mut end_ro).desired_width(140.0),
                );
                ui.end_row();

                // Row 6: Distance + Manual Ω + Solid Angle
                ui.label("Distance:");
                let dist_changed = ui
                    .add(
                        egui::DragValue::new(&mut d.distance_cm)
                            .range(0.0..=1e6)
                            .speed(0.1)
                            .suffix(" cm"),
                    )
                    .changed();
                let dist_u_changed = ui
                    .add(
                        egui::DragValue::new(&mut d.distance_uncert_cm)
                            .range(0.0..=1e6)
                            .speed(0.05)
                            .prefix("± ")
                            .suffix(" cm"),
                    )
                    .changed();
                let manual_changed = ui.checkbox(&mut d.manual_solid_angle, "Manual Ω").changed();
                if (dist_changed || dist_u_changed || (manual_changed && !d.manual_solid_angle))
                    && !d.manual_solid_angle
                {
                    d.recompute_auto_solid_angle(detector_area_cm2, detector_area_unc_cm2);
                }
                ui.add_enabled(
                    d.manual_solid_angle,
                    egui::DragValue::new(&mut d.solid_angle)
                        .range(0.0..=1e6)
                        .speed(1e-5)
                        .fixed_decimals(7)
                        .suffix(" sr"),
                );
                ui.add_enabled(
                    d.manual_solid_angle,
                    egui::DragValue::new(&mut d.solid_angle_uncert)
                        .range(0.0..=1e6)
                        .speed(1e-6)
                        .fixed_decimals(7)
                        .prefix("± ")
                        .suffix(" sr"),
                );
                ui.end_row();
            });
    }

    fn render_instrument_and_calc(
        &mut self,
        ui: &mut egui::Ui,
        generic_instruments: &[String],
        unique_instruments: &[String],
        peaks: &[PeakRow],
    ) {
        let mut area_changed = false;
        ui.horizontal(|ui| {
            ui.label("Instrument:");
            egui::ComboBox::from_id_salt("eff_instr_combo")
                .selected_text(&self.selected_instrument)
                .show_ui(ui, |ui| {
                    for k in generic_instruments {
                        ui.selectable_value(&mut self.selected_instrument, k.clone(), k);
                    }
                    if !generic_instruments.is_empty() && !unique_instruments.is_empty() {
                        ui.separator();
                    }
                    for k in unique_instruments {
                        ui.selectable_value(&mut self.selected_instrument, k.clone(), k);
                    }
                });
            ui.label("Detector area:");
            if ui
                .add(
                    egui::DragValue::new(&mut self.detector_area_cm2)
                        .range(0.0..=1e12)
                        .speed(0.1)
                        .suffix(" cm²"),
                )
                .changed()
            {
                area_changed = true;
            }
            if ui
                .add(
                    egui::DragValue::new(&mut self.detector_area_unc_cm2)
                        .range(0.0..=1e12)
                        .speed(0.01)
                        .prefix("± ")
                        .suffix(" cm²"),
                )
                .changed()
            {
                area_changed = true;
            }
        });
        if area_changed {
            self.recompute_all_auto_solid_angles();
        }

        let mut do_calc = false;
        ui.horizontal(|ui| {
            if ui.button("Calculate").clicked() {
                do_calc = true;
            }
            ui.checkbox(&mut self.weighted_fit, "Weighted Fit")
                .on_hover_text(
                    "Apply a 1/s² weight to each point where s is the \nstandard deviation during optimization",
                );
        });
        if !self.status_msg.is_empty() {
            ui.add(egui::Label::new(&self.status_msg).wrap());
        }

        if do_calc {
            self.calculate(peaks);
        }
    }

    fn render_bottom_buttons(&mut self, ui: &mut egui::Ui, io_manager: &IoManager) -> bool {
        let mut do_assign_one = false;
        let mut do_assign_model = false;
        let mut close_clicked = false;

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                close_clicked = true;
            }
            if ui
                .button("Assign to Selected Instrument")
                .on_hover_text("Assign the calculation to only the selected Instrument")
                .clicked()
            {
                do_assign_one = true;
            }
            if ui
                .button("Assign to Instrument Model")
                .on_hover_text(
                    "Assign the calculation to all instruments of the same model as the selected instrument",
                )
                .clicked()
            {
                do_assign_model = true;
            }
        });

        if do_assign_one {
            self.assign_to_instruments(io_manager, false);
        }
        if do_assign_model {
            self.assign_to_instruments(io_manager, true);
        }
        close_clicked
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_numerics::Quantity;
    use ndarray::Array1;

    use super::*;
    use luracs_core::ForegroundInput;
    use luracs_core::theme::ColorScheme;
    use luracs_domain::{Emission, Roi, SpectrumData, dimensionless};
    use luracs_numerics::{BkgType, Fit, FitType};

    fn make_nuclide_roi(tag: &str, alias: &str, energy_kev: f64, counts: f64) -> Roi {
        let q_e = Quantity::new(energy_kev, 0.5, dimensionless());
        let q_i = Quantity::new(85.0, 1.0, dimensionless());
        let em = Emission {
            parent_nuclide: Some("Cs-137".parse().unwrap()),
            energy_kev: Some(q_e),
            intensity_percent: Some(q_i),
            r#type: None,
            origin: None,
        };
        let fit = Fit {
            region_lower: None,
            region_upper: None,
            lower: energy_kev - 10.0,
            upper: energy_kev + 10.0,
            peak: luracs_core::PeakShape::Gaussian {
                amplitude: 100.0,
                amplitude_err: 5.0,
                center: energy_kev,
                center_err: 0.1,
                sigma: 4.0,
                sigma_err: 0.2,
            },
            continuum: luracs_core::ContinuumShape::None,
            quality: luracs_core::FitQuality::default(),
            bkg_est_channels: 3,
            g: counts,
            b: 0.0,
            n: counts,
            peak_area: counts,
            g_err: counts.sqrt(),
            b_err: 0.0,
            n_err: counts.sqrt(),
            peak_area_err: counts.sqrt(),
        };
        Roi {
            tag: tag.to_string(),
            alias: alias.to_string(),
            spectrum: "spec_a".to_string(),
            roi_bound: (0.0, 10.0),
            region_bound: (0.0, 10.0),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: Some(fit),
            roi_counts: counts,
            live_time: 100.0,
            emission: Some(em),
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_core::RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        }
    }

    fn make_spectrum_manager_with_peaks() -> SpectrumManager {
        let dir = std::env::temp_dir().join("luracs_eff_win_sm");
        drop(std::fs::create_dir_all(&dir));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir,
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
        sm.create_spectrum("spec_a", 128, None, false).unwrap();
        sm.set_foreground_spectrum(
            "spec_a",
            ForegroundInput::Raw(SpectrumData {
                y_axis: Array1::from_vec(vec![10.0; 128]),
                channels: 128,
                total_counts: 1280,
                live_time: 100.0,
                real_time: Some(120.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: Some(t0),
                end_date: Some(t1),
                spectrum_name: None,
                instrument: None,
            }),
        )
        .unwrap();
        let rois: Vec<Roi> = [
            (122.0, 5000.0),
            (344.0, 3200.0),
            (661.7, 1800.0),
            (1173.2, 950.0),
        ]
        .iter()
        .enumerate()
        .map(|(i, (e, c))| make_nuclide_roi(&format!("roi_{i}"), &format!("Peak {i}"), *e, *c))
        .collect();
        if let Some(spec) = sm.spectrum_registry.get_mut("spec_a") {
            for roi in rois {
                spec.set_roi(roi);
            }
        }
        sm
    }

    #[test]
    fn test_units_and_formatting() {
        assert_eq!(TimeUnit::ALL.len(), 7);
        assert_eq!(TimeUnit::Min.label(), "min");
        assert!((TimeUnit::H.seconds() - 3600.0).abs() < 1e-9);
        assert_eq!(ActivityUnit::ALL.len(), 9);
        assert_eq!(ActivityUnit::KBq.label(), "kBq");
        assert!((ActivityUnit::Ci.bq() - 3.7e10).abs() < 1e-6);

        assert_eq!(format_duration_unit(0.0), (0.0, TimeUnit::S));
        assert_eq!(format_duration_unit(120.0), (2.0, TimeUnit::Min));
        assert_eq!(format_duration_unit(1e-7).1, TimeUnit::Us);

        assert_eq!(format_activity_unit(0.0, 0.0), (0.0, 0.0, ActivityUnit::Bq));
        assert_eq!(
            format_activity_unit(2_000.0, 100.0),
            (2.0, 0.1, ActivityUnit::KBq)
        );
        assert_eq!(
            format_activity_unit(0.5, 0.05),
            (0.5, 0.05, ActivityUnit::Bq)
        );

        assert_eq!(format_timedelta_hms(120), "0:02:00");
        assert_eq!(format_timedelta_hms(90_061), "1 day, 1:01:01");
        assert_eq!(format_timedelta_hms(-65), "-0:01:05");

        assert!(parse_datetime_local("2025-01-01T12:00:00Z").is_some());
        assert!(parse_datetime_local("2025-01-01T12:00:00.123456").is_some());
        assert!(parse_datetime_local("2025-01-01 12:00:00").is_some());
        assert!(parse_datetime_local("invalid").is_none());
    }

    #[test]
    fn test_decay_and_efficiency_math_matches_python() {
        let (a_half, _) = decay_corrected_activity(1000.0, 50.0, 100.0, 100.0);
        assert!((a_half - 500.0).abs() < 1e-6);
        assert_eq!(
            decay_corrected_activity(1000.0, 50.0, 0.0, 100.0),
            (1000.0, 50.0)
        );

        let (decays, _) = number_of_decays(1000.0, 10.0, 100.0, 100.0);
        let expected = 1000.0 * (100.0 / LN_2) * 0.5;
        assert!((decays - expected).abs() < 1e-6);
        assert_eq!(number_of_decays(1000.0, 10.0, 100.0, 0.0), (0.0, 0.0));
        assert_eq!(number_of_decays(1000.0, 10.0, -1.0, 5.0), (5000.0, 50.0));

        assert_eq!(compute_solid_angle(1.0, 0.1, 0.0, 0.1), (0.0, 0.0));
        let (om, om_u) = compute_solid_angle(4.0 * PI * 100.0, 0.0, 10.0, 0.0);
        assert!((om - 1.0).abs() < 1e-9);
        assert!(om_u.abs() < 1e-9);

        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:01:40").unwrap(); // 100s
        let src = EfficiencySource {
            name: "Source 0".into(),
            half_life_s: 1e12,
            ref_activity_bq: 1000.0,
            ref_activity_uncert_bq: 10.0,
            calibration_time: t0.clone(),
            measurement_start: t0.clone(),
            measurement_end: t1,
            distance_cm: 10.0,
            distance_uncert_cm: 0.0,
            measurement_decay_compensate: false,
            ..EfficiencySource::default()
        };
        // solid_angle = 1.0, A = 1000 Bq, yield = 1.0, cps = 50 -> eff = 50 / 1000 = 0.05
        let (eff, unc) =
            compute_point_efficiency(&src, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
        assert!((eff - 0.05).abs() < 1e-9);
        assert!(unc > 0.0);

        // Validation errors match Python's ValueError checks
        assert!(compute_point_efficiency(&src, 1.0, 0.0, 50.0, 5.0, 0.0, 0.0).is_err());
        let zero_dur = EfficiencySource {
            measurement_end: t0,
            ..src.clone()
        };
        assert!(
            compute_point_efficiency(&zero_dur, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0)
                .is_err()
        );

        let mut manual_src = EfficiencySource {
            measurement_decay_compensate: true,
            manual_solid_angle: true,
            solid_angle: 0.0,
            ..src
        };
        assert!(compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).is_err());
        manual_src.solid_angle = 0.05;
        manual_src.solid_angle_uncert = 0.001;
        let (eff_m, _) =
            compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
        assert!((eff_m - 1.0).abs() < 1e-4);
    }

    #[test]
    fn test_source_json_roundtrip_and_python_naive_iso() {
        let src = EfficiencySource {
            name: "Source 0".into(),
            nuclide: "Cs137".into(),
            ..EfficiencySource::default()
        };
        let json = serde_json::to_string(&vec![src.clone()]).unwrap();
        let back: Vec<EfficiencySource> = serde_json::from_str(&json).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].name, src.name);
        assert_eq!(back[0].nuclide, src.nuclide);
        assert_eq!(back[0].display_label(), "Source 0 - [Cs137]");

        // Python `datetime.isoformat()` produces naive ISO strings without timezone
        let py_json = r#"[{
            "name": "Source 0",
            "nuclide": "Other",
            "spectrum": "None",
            "half_life_s": 1000.0,
            "ref_activity_Bq": 37000.0,
            "ref_activity_uncert_Bq": 500.0,
            "calibration_time": "2026-01-01T12:00:00",
            "measurement_start": "2026-01-02T12:00:00.500000",
            "measurement_end": "2026-01-02T13:00:00",
            "distance_cm": 10.0,
            "distance_uncert_cm": 0.2,
            "solid_angle": 0.001,
            "solid_angle_uncert": 0.0001,
            "measurement_decay_compensate": true,
            "manual_solid_angle": false
        }]"#;
        let parsed: Vec<EfficiencySource> = serde_json::from_str(py_json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].display_label(), "Source 0");
        assert!((parsed[0].ref_activity_bq - 37000.0).abs() < 1e-9);
    }

    #[test]
    fn test_kittest_closed_render_is_noop() {
        let mut win = EfficiencyWindow::new(None);
        let dir = std::env::temp_dir().join("luracs_eff_win_closed");
        drop(std::fs::create_dir_all(&dir));
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir,
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io = IoManager::new(
            std::path::Path::new("."),
            std::path::PathBuf::from("."),
            false,
            noop(),
            noop(),
            noop(),
            noop(),
        );
        let mut harness = Harness::builder().build_ui(|ui| {
            win.render(ui, &sm, &io);
        });
        harness.run();
        drop(harness);
        assert!(!win.open);
    }

    #[test]
    fn test_kittest_auto_assign_sources_calculate_and_assign() {
        struct State {
            win: EfficiencyWindow,
            sm: SpectrumManager,
            io: IoManager,
            closed: bool,
        }
        let mut win = EfficiencyWindow::new(None);
        win.open();
        let sm = make_spectrum_manager_with_peaks();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io = IoManager::new(
            std::path::Path::new("."),
            std::path::PathBuf::from("."),
            false,
            noop(),
            noop(),
            noop(),
            noop(),
        );
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 720.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    if state.win.render_contents(ui, &state.sm, &state.io) {
                        state.closed = true;
                    }
                },
                State {
                    win,
                    sm,
                    io,
                    closed: false,
                },
            );
        harness.run();

        // On open, auto_assign_sources created Source 0 for Cs-137 in spec_a,
        // populated timestamps from spec_a, and auto-checked all 4 fitted+emission peaks!
        assert_eq!(harness.state().win.sources.len(), 1);
        assert_eq!(harness.state().win.selected_peaks.len(), 4);
        assert_eq!(harness.state().win.peak_sources.len(), 4);

        // Add and remove a source via UI buttons.
        harness.get_by_label("Add Source").click();
        harness.run();
        assert_eq!(harness.state().win.sources.len(), 2);
        assert_eq!(harness.state().win.selected_source, Some(1));

        harness.get_by_label("Remove Source").click();
        harness.run();
        assert_eq!(harness.state().win.sources.len(), 1);
        assert_eq!(harness.state().win.selected_source, Some(0));

        // Try assigning before fit.
        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        assert_eq!(
            harness.state().win.status_msg,
            "Calculate a valid 4-parameter fit first."
        );

        // Configure activity + distance on auto-assigned Source 0 and calculate -> 4-param fit runs.
        let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
        let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
        {
            let src = &mut harness.state_mut().win.sources[0];
            src.ref_activity_bq = 3.7e7;
            src.ref_activity_uncert_bq = 1.85e6;
            src.distance_cm = 10.0;
            src.distance_uncert_cm = 0.2;
            src.calibration_time = t0.clone();
            src.measurement_start = t0;
            src.measurement_end = t1;
        }
        harness.state_mut().win.draft =
            Some(SourceUiDraft::from_source(&harness.state().win.sources[0]));

        harness.get_by_label("Calculate").click();
        harness.run();
        assert_eq!(
            harness.state().win.energies.len(),
            4,
            "status: {}",
            harness.state().win.status_msg
        );
        assert_eq!(
            harness.state().win.fit_params.len(),
            4,
            "status: {}",
            harness.state().win.status_msg
        );
        assert!(harness.state().win.status_msg.contains("Fitted 4 points"));

        // Assign buttons + Close button.
        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        assert!(
            harness
                .state()
                .win
                .status_msg
                .contains("Assigned efficiency curve to")
        );
        harness.get_by_label("Assign to Instrument Model").click();
        harness.run();
        assert!(
            harness
                .state()
                .win
                .status_msg
                .contains("Assigned efficiency curve to")
        );

        // JSON export/import slots (import appends matching Python).
        let tmp = std::env::temp_dir().join("luracs_eff_win_test.json");
        drop(std::fs::remove_file(&tmp));
        harness
            .state_mut()
            .win
            .export_slot
            .set_ready_for_test(Some(tmp.clone()));
        harness.run();
        assert!(harness.state().win.status_msg.contains("Saved"));

        harness
            .state_mut()
            .win
            .import_slot
            .set_ready_for_test(Some(tmp.clone()));
        harness.run();
        assert!(harness.state().win.status_msg.contains("Loaded 1 source"));
        assert_eq!(harness.state().win.sources.len(), 2);
        drop(std::fs::remove_file(&tmp));

        // Close button signals close.
        harness.get_by_label("Close").click();
        harness.run();
        assert!(harness.state().closed);
    }
}
