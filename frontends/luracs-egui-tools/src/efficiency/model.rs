//! Data models, UI drafts, serialization, and formatting helpers for the
//! efficiency calibration panel.

mod python_iso_datetime {
    use jiff::ZonedDateTime;
    use luracs_domain::datetime;
    use serde::{Deserialize as _, Deserializer, Serializer};

    use super::parse_datetime_local;

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<ZonedDateTime, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        parse_datetime_local(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid ISO-8601 datetime: {raw:?}")))
    }

    /// Written as RFC 3339 with a numeric offset (Python `datetime.fromisoformat` compatible).
    pub(super) fn serialize<S>(dt: &ZonedDateTime, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&datetime::to_rfc3339(dt))
    }
}

use iridium::kinetics::decay_activity_uncertain;
use iridium::{ActivityUnit, NuclideId, TimeUnit, Uncertain};
use jiff::{SignedDuration, ZonedDateTime};
use luracs_core::SpectrumManager;
use luracs_domain::{CountField, Roi, datetime};
use serde::{Deserialize, Serialize};

use super::physics::compute_solid_angle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EffPeakCol {
    Counts,
    Energy,
    Nuclide,
    Roi,
    Source,
    Spectrum,
    Yield,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct EfficiencySource {
    #[serde(with = "python_iso_datetime")]
    pub(super) calibration_time: ZonedDateTime,
    pub(super) distance_cm: f64,
    pub(super) distance_uncert_cm: f64,
    pub(super) half_life_s: f64,
    pub(super) manual_solid_angle: bool,
    pub(super) measurement_decay_compensate: bool,
    #[serde(with = "python_iso_datetime")]
    pub(super) measurement_end: ZonedDateTime,
    #[serde(with = "python_iso_datetime")]
    pub(super) measurement_start: ZonedDateTime,
    pub(super) name: String,
    pub(super) nuclide: String,
    #[serde(rename = "ref_activity_Bq")]
    pub(super) ref_activity_bq: f64,
    #[serde(rename = "ref_activity_uncert_Bq")]
    pub(super) ref_activity_uncert_bq: f64,
    pub(super) solid_angle: f64,
    pub(super) solid_angle_uncert: f64,
    pub(super) spectrum: String,
}

#[derive(Debug, Clone)]
pub(super) struct PeakRow {
    pub(super) display_cps: Option<f64>,
    pub(super) energy_kev: f64,
    pub(super) has_emission: bool,
    pub(super) has_fit: bool,
    pub(super) net_cps: Option<f64>,
    pub(super) net_cps_uncert: f64,
    pub(super) nuclide: String,
    pub(super) roi_alias: String,
    pub(super) spectrum: String,
    pub(super) tag: String,
    pub(super) yield_frac: f64,
    pub(super) yield_uncert: f64,
}

#[derive(Debug, Clone)]
pub(super) struct SourceUiDraft {
    pub(super) activity_uncert: f64,
    pub(super) activity_unit: ActivityUnit,
    pub(super) activity_val: f64,
    pub(super) calibration_str: String,
    pub(super) distance_cm: f64,
    pub(super) distance_uncert_cm: f64,
    pub(super) half_life_unit: TimeUnit,
    pub(super) half_life_val: f64,
    pub(super) manual_solid_angle: bool,
    pub(super) meas_end_str: String,
    pub(super) meas_start_str: String,
    pub(super) measurement_decay_compensate: bool,
    pub(super) name: String,
    pub(super) nuclide: String,
    pub(super) solid_angle: f64,
    pub(super) solid_angle_uncert: f64,
    pub(super) spectrum: String,
}

impl Default for EfficiencySource {
    fn default() -> Self {
        let now = datetime::now();
        Self {
            name: "Unused".to_owned(),
            nuclide: "Other".to_owned(),
            spectrum: "None".to_owned(),
            half_life_s: 0.0_f64,
            ref_activity_bq: 0.0_f64,
            ref_activity_uncert_bq: 0.0_f64,
            calibration_time: now.clone(),
            measurement_start: now.clone(),
            measurement_end: now,
            distance_cm: 0.0_f64,
            distance_uncert_cm: 0.0_f64,
            solid_angle: 0.0_f64,
            solid_angle_uncert: 0.0_f64,
            measurement_decay_compensate: true,
            manual_solid_angle: false,
        }
    }
}

impl EfficiencySource {
    pub(super) fn display_label(&self) -> String {
        if self.nuclide == "Other" || self.nuclide.is_empty() {
            self.name.clone()
        } else {
            format!("{} - [{}]", self.name, self.nuclide)
        }
    }
}

impl PeakRow {
    pub(super) const fn is_selectable(&self) -> bool {
        self.has_fit && self.has_emission
    }
}

impl SourceUiDraft {
    pub(super) fn apply_spectrum_timestamps(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(spect) = spectrum_manager.spectrum_registry.get(&self.spectrum) else {
            return;
        };
        let Some(fg) = spect.foreground.as_ref() else {
            return;
        };
        let duration = fg
            .real_time
            .filter(|&val| val > 0.0_f64 && val.is_finite())
            .unwrap_or(fg.live_time);
        if duration <= 0.0_f64 || !duration.is_finite() {
            return;
        }
        let dur_ms = f64_to_i64_saturating((duration * 1000.0_f64).round());
        let delta = SignedDuration::from_millis(dur_ms);
        let (start, end) = match (&fg.start_date, &fg.end_date) {
            (None, None) => return,
            (None, Some(end_dt)) => (
                end_dt.checked_sub(delta).unwrap_or_else(|_| end_dt.clone()),
                end_dt.clone(),
            ),
            (Some(start_dt), None) => (
                start_dt.clone(),
                start_dt
                    .checked_add(delta)
                    .unwrap_or_else(|_| start_dt.clone()),
            ),
            (Some(start_dt), Some(end_dt)) => (start_dt.clone(), end_dt.clone()),
        };
        self.meas_start_str = datetime::to_local_string(&start);
        self.meas_end_str = datetime::to_local_string(&end);
    }

    pub(super) fn from_source(src: &EfficiencySource) -> Self {
        let (hl_val, hl_unit) = TimeUnit::scale(src.half_life_s);
        let (act_scaled, act_unit) = ActivityUnit::scale_si_uncertain(Uncertain::new(
            src.ref_activity_bq,
            src.ref_activity_uncert_bq,
        ));
        let (act_val, act_uncert) = (act_scaled.value, act_scaled.uncertainty.unwrap_or(0.0_f64));
        Self {
            name: src.name.clone(),
            nuclide: src.nuclide.clone(),
            spectrum: src.spectrum.clone(),
            half_life_val: hl_val,
            half_life_unit: hl_unit,
            activity_val: act_val,
            activity_uncert: act_uncert,
            activity_unit: act_unit,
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

    pub(super) fn live_activity_texts(&self) -> (String, String) {
        let half_life = self.half_life_val * self.half_life_unit.seconds();
        if half_life <= 0.0_f64 || !half_life.is_finite() {
            return (String::new(), String::new());
        }
        let (Some(cal), Some(start), Some(end)) = (
            parse_datetime_local(&self.calibration_str),
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) else {
            return (String::new(), String::new());
        };
        let a0 = Uncertain::new(
            self.activity_unit.to_bq(self.activity_val),
            self.activity_unit.to_bq(self.activity_uncert),
        );
        let dt_calib_s = i64_to_f64(start.duration_since(&cal).as_secs());
        let dt_meas_s = i64_to_f64(end.duration_since(&start).as_secs());

        let a_start = decay_activity_uncertain(a0, half_life, dt_calib_s);
        let (fs, su) = ActivityUnit::scale_si_uncertain(a_start);
        let start_txt = format!(
            "{:.4}±{:.4} {su}",
            fs.value,
            fs.uncertainty.unwrap_or(0.0_f64)
        );

        let end_txt = if self.measurement_decay_compensate {
            let a_end = decay_activity_uncertain(a_start, half_life, dt_meas_s);
            let (fe, eu) = ActivityUnit::scale_si_uncertain(a_end);
            format!(
                "{:.4}±{:.4} {eu}",
                fe.value,
                fe.uncertainty.unwrap_or(0.0_f64)
            )
        } else {
            start_txt.clone()
        };
        (start_txt, end_txt)
    }

    pub(super) fn measurement_duration_text(&self) -> String {
        match (
            parse_datetime_local(&self.meas_start_str),
            parse_datetime_local(&self.meas_end_str),
        ) {
            (Some(start_dt), Some(end_dt)) => {
                format_timedelta_hms(end_dt.duration_since(&start_dt).as_secs())
            }
            _ => String::new(),
        }
    }

    pub(super) fn recompute_auto_solid_angle(
        &mut self,
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
    ) {
        if self.manual_solid_angle || detector_area_cm2 <= 0.0_f64 || self.distance_cm <= 0.0_f64 {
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

    pub(super) fn to_source(&self, fallback: &EfficiencySource) -> EfficiencySource {
        EfficiencySource {
            name: self.name.clone(),
            nuclide: self.nuclide.clone(),
            spectrum: self.spectrum.clone(),
            half_life_s: self.half_life_val * self.half_life_unit.seconds(),
            ref_activity_bq: self.activity_unit.to_bq(self.activity_val),
            ref_activity_uncert_bq: self.activity_unit.to_bq(self.activity_uncert),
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
}

fn f64_to_i64_saturating(val: f64) -> i64 {
    if val.is_nan() {
        return 0_i64;
    }
    let bits = val.to_bits();
    let is_neg = (bits >> 63_u32) != 0_u64;
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_i64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return if is_neg { i64::MIN } else { i64::MAX };
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    let mag_i64 = i64::try_from(mag).unwrap_or(i64::MAX);
    if is_neg {
        mag_i64.saturating_neg()
    } else {
        mag_i64
    }
}

/// Formats a signed duration in seconds as `[N day(s), ]H:MM:SS`.
pub(super) fn format_timedelta_hms(total_seconds: i64) -> String {
    let neg = total_seconds < 0;
    let abs_s = total_seconds.unsigned_abs();
    let days = abs_s / 86_400;
    let rem = abs_s % 86_400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let secs = rem % 60;
    let sign = if neg { "-" } else { "" };
    match days.cmp(&1) {
        std::cmp::Ordering::Equal => format!("{sign}1 day, {hours}:{mins:02}:{secs:02}"),
        std::cmp::Ordering::Greater => format!("{sign}{days} days, {hours}:{mins:02}:{secs:02}"),
        std::cmp::Ordering::Less => format!("{sign}{hours}:{mins:02}:{secs:02}"),
    }
}

fn i64_to_f64(val: i64) -> f64 {
    let mag = u64_to_f64(val.unsigned_abs());
    if val < 0 { -mag } else { mag }
}

pub(super) fn nuclides_match(lhs: &str, rhs: &str) -> bool {
    if lhs == rhs {
        return true;
    }
    match (NuclideId::from_name(lhs), NuclideId::from_name(rhs)) {
        (Ok(na), Ok(nb)) => na == nb,
        _ => false,
    }
}

/// Parses a user-typed or serialized date-time, preserving explicit offsets and
/// interpreting zone-less strings in the system time zone.
pub(super) fn parse_datetime_local(raw: &str) -> Option<ZonedDateTime> {
    datetime::parse_local(raw)
}

pub(super) fn peak_row_from_roi(spec_name: &str, roi: &Roi) -> PeakRow {
    let has_fit = roi.fit.is_some();
    let has_emission = roi.emission.is_some();
    let (nuclide, energy_kev, yield_frac, yield_uncert) = roi.emission.as_ref().map_or_else(
        || {
            let energy = roi
                .get_count_data(CountField::Mu, false)
                .filter(|val| val.is_finite())
                .unwrap_or_else(|| f64::midpoint(roi.roi_bound.0, roi.roi_bound.1));
            ("None".to_owned(), energy, 0.0_f64, 0.0_f64)
        },
        |em| {
            let nuc = em
                .parent_nuclide
                .map_or_else(|| "Other".to_owned(), NuclideId::to_name);
            let energy = em
                .energy_kev
                .as_ref()
                .map_or(0.0_f64, |qty| qty.value.mean());
            let (yf, yu) = em
                .intensity_percent
                .as_ref()
                .map_or((0.0_f64, 0.0_f64), |qty| {
                    (
                        qty.value.mean() / 100.0_f64,
                        qty.value.std_dev() / 100.0_f64,
                    )
                });
            (nuc, energy, yf, yu)
        },
    );

    let display_cps = roi
        .get_count_data(CountField::PeakArea, true)
        .filter(|val| val.is_finite());

    let net_cps = roi
        .get_count_data(CountField::Net, true)
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .or_else(|| {
            roi.get_count_data(CountField::PeakArea, true)
                .filter(|val| val.is_finite() && *val > 0.0_f64)
        });

    let net_cps_uncert = roi
        .get_count_data(CountField::NErr, true)
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .or_else(|| {
            roi.get_count_data(CountField::PeakAreaErr, true)
                .filter(|val| val.is_finite() && *val > 0.0_f64)
        })
        .unwrap_or_else(|| {
            let live_time = roi.live_time.max(1e-9_f64);
            net_cps.map_or(0.0_f64, |cps| {
                (cps * live_time).max(1.0_f64).sqrt() / live_time
            })
        });

    let spectrum = if roi.spectrum.is_empty() {
        spec_name.to_owned()
    } else {
        roi.spectrum.clone()
    };

    PeakRow {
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
    }
}

fn u64_to_f64(val: u64) -> f64 {
    let hi = u32::try_from(val >> 32_u32).unwrap_or(0);
    let lo = u32::try_from(val & 0xFFFF_FFFF_u64).unwrap_or(0);
    f64::from(hi).mul_add(4_294_967_296.0_f64, f64::from(lo))
}
