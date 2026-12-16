//! Gamma-ray spectrum containers ([`Spectrum`] and [`SpectrumData`]).
//!
//! A [`Spectrum`] maintains a channel-count invariant: `x_axis.len()`,
//! `foreground.channels`, and `background.channels` (when present) must all
//! equal `Spectrum::channels`.

use std::collections::HashMap;
use std::sync::Arc;

use crate::Color;
use ndarray::Array1;

use super::instrument::UniqueInstrument;
use super::roi::Roi;
use luracs_numerics::{interp, polyval};

/// Gamma-ray spectrum holding foreground/background data, energy calibration,
/// ROIs, plot styling, and an optional shared instrument reference.
///
/// # Examples
///
/// ```
/// use luracs_domain::{Spectrum, SpectrumData};
/// use ndarray::Array1;
///
/// let mut spec = Spectrum::new(4, "Co-60");
/// spec.apply_calibration(vec![10.0, 0.0]);
/// spec.set_foreground(
///     SpectrumData {
///         y_axis: Array1::from_vec(vec![10.0, 20.0, 0.0, 40.0]),
///         channels: 4,
///         total_counts: 70,
///         live_time: 2.0,
///         real_time: Some(2.0),
///         avg_dose_rate: None,
///         avg_cps: None,
///         start_date: None,
///         end_date: None,
///         spectrum_name: None,
///         instrument: None,
///     },
///     None,
/// );
///
/// assert_eq!(spec.get_channel_from_energy(20.0), 2);
/// assert_eq!(spec.get_foreground(false, true).unwrap()[3], 20.0);
/// ```
#[derive(Debug, Clone)]
pub struct Spectrum {
    /// Display name and lookup key for this spectrum.
    pub name: String,
    /// Number of spectrum channels (bins); defines the expected length of
    /// [`Self::x_axis`], [`Self::foreground`], and [`Self::background`].
    pub channels: usize,
    /// Free-text operator notes.
    pub remark: String,

    /// Acquisition source or connection identifier (e.g. device URI or file path).
    pub connection: Option<String>,
    /// Detector serial or unique identifier string.
    pub instrument_id: Option<String>,
    /// Detector model designation string.
    pub instrument_model: Option<String>,

    /// Primary measured spectrum data, if loaded.
    pub foreground: Option<SpectrumData>,
    /// Associated background spectrum data used for subtraction, if loaded.
    pub background: Option<SpectrumData>,
    /// Channel-index or calibrated energy (`keV`) coordinates of length [`Self::channels`].
    pub x_axis: Array1<f64>,

    /// Regions of interest attached to this spectrum, keyed by [`Roi::tag`].
    pub rois: HashMap<String, Roi>,

    /// Plot color for the foreground trace.
    pub color_foreground: Color,
    /// Plot color for the background trace.
    pub color_background: Color,

    /// Polynomial energy-calibration coefficients `[a_n, …, a_0]` in descending
    /// degree order, mapping channel index to `keV`.
    pub calibration_coefficients: Option<Vec<f64>>,
    /// `true` when a non-identity energy calibration has been applied to [`Self::x_axis`].
    pub calibrated: bool,

    /// Whether ROIs on this spectrum should be automatically fitted.
    pub fit_rois: bool,
    /// Whether this spectrum is currently visible in the plot.
    pub show_in_plot: bool,

    /// Shared instrument reference; stored in an [`Arc`] so multiple spectra
    /// can reference the same [`UniqueInstrument`] without cloning it.
    pub instrument: Option<Arc<UniqueInstrument>>,
}

/// Raw channel-count histogram and acquisition metadata for a single
/// foreground or background measurement.
#[derive(Debug, Clone)]
pub struct SpectrumData {
    /// Per-channel raw counts; length should equal [`Self::channels`].
    pub y_axis: Array1<f64>,
    /// Number of channels in [`Self::y_axis`].
    pub channels: usize,
    /// Sum of counts across all channels.
    pub total_counts: u64,
    /// Detector live time in seconds (`s`).
    pub live_time: f64,
    /// Elapsed wall-clock real time in seconds (`s`), if recorded.
    pub real_time: Option<f64>,
    /// Average ambient dose rate in `uSv/h`, if recorded.
    pub avg_dose_rate: Option<f64>,
    /// Average gross count rate in `counts/s`, if recorded.
    pub avg_cps: Option<f64>,
    /// Acquisition start timestamp, if recorded.
    pub start_date: Option<jiff::ZonedDateTime>,
    /// Acquisition end timestamp, if recorded.
    pub end_date: Option<jiff::ZonedDateTime>,
    /// Optional label identifying this specific measurement.
    pub spectrum_name: Option<String>,
    /// Shared instrument reference associated with this measurement.
    pub instrument: Option<Arc<UniqueInstrument>>,
}

impl Spectrum {
    /// Applies a polynomial energy calibration to [`Self::x_axis`].
    ///
    /// `coefficients` are ordered highest degree first (`[a_n, a_{n-1}, …, a_0]`),
    /// producing energy in `keV` for each channel index `0..self.channels`.
    /// Passing an identity polynomial (`E(ch) = 1.0 * ch + 0.0`, with any number
    /// of leading zeros) leaves [`Self::calibrated`] as `false`.
    pub fn apply_calibration(&mut self, coefficients: Vec<f64>) {
        self.x_axis =
            Array1::from_iter((0..self.channels).map(|i| polyval(&coefficients, i as f64)));

        // NOTE: Coefficients are descending-degree `[a_n, …, a_1, a_0]`, so the
        // identity map `E(ch) = ch` has `a_0 == 0.0`, `a_1 == 1.0`, and all
        // higher-order terms `a_2..=a_n == 0.0`.
        let len = coefficients.len();
        let is_identity = len >= 2
            && coefficients[len - 1] == 0.0
            && coefficients[len - 2] == 1.0
            && coefficients[..len - 2].iter().all(|&c| c == 0.0);
        self.calibrated = !is_identity;
        self.calibration_coefficients = Some(coefficients);
    }

    /// Detaches any assigned [`UniqueInstrument`] from this spectrum.
    pub fn clear_instrument(&mut self) {
        self.instrument = None;
    }

    /// Returns the background channel values, optionally scaled to `counts/s`
    /// and/or base-10 logarithm.
    ///
    /// Returns `None` if no background is loaded, or if `cps` is `true` and
    /// `background.live_time <= 0.0`. When `log` is `true`, non-positive bins
    /// map to `f64::NAN`.
    pub fn get_background(&self, log: bool, cps: bool) -> Option<Array1<f64>> {
        let bg = self.background.as_ref()?;

        let bkg_y_data = if cps {
            if bg.live_time > 0.0 {
                bg.y_axis.mapv(|v| v / bg.live_time)
            } else {
                return None;
            }
        } else {
            bg.y_axis.clone()
        };

        if log {
            // NOTE: Map non-positive values to `NaN` rather than `-inf` so log
            // plots cleanly break across empty bins.
            Some(bkg_y_data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(bkg_y_data)
        }
    }

    /// Returns the background-subtracted spectrum in `counts/s`, optionally in
    /// base-10 logarithm.
    ///
    /// Returns `None` if no foreground is loaded, or if live time is non-positive.
    /// When no background is loaded, falls back to the linear foreground rate in
    /// `counts/s` (without applying `log`). When `log` is `true` and a background
    /// is present, non-positive net bins map to `f64::NAN`.
    pub fn get_bkg_sub(&self, log: bool) -> Option<Array1<f64>> {
        self.foreground.as_ref()?;

        // NOTE: Legacy fallback returns linear foreground `counts/s` when no
        // background is loaded, intentionally ignoring `log`.
        if self.background.is_none() {
            return self.get_foreground(false, true);
        }

        let fg = self.get_foreground(false, true)?;
        let bg = self.get_background(false, true)?;
        let data = fg - bg;

        if log {
            // NOTE: Map non-positive net rates to `NaN` so log plots break cleanly.
            Some(data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(data)
        }
    }

    /// Converts an energy `e_kev` (in `keV`) to a channel index using the active calibration.
    ///
    /// When the spectrum is uncalibrated, rounds `e_kev` directly to `usize`.
    pub fn get_channel_from_energy(&self, e_kev: f64) -> usize {
        let Some(coeffs) = self.calibration_coefficients.as_ref() else {
            return e_kev.round() as usize;
        };

        if !self.calibrated {
            return e_kev.round() as usize;
        }

        let channels: Vec<f64> = (0..self.channels).map(|i| i as f64).collect();
        let energies: Vec<f64> = channels.iter().map(|&ch| polyval(coeffs, ch)).collect();

        interp(e_kev, &energies, &channels) as usize
    }

    /// Returns the foreground channel values, optionally scaled to `counts/s`
    /// and/or base-10 logarithm.
    ///
    /// Returns a zero-filled array of length [`Self::channels`] when no foreground
    /// is loaded. Returns `None` only when a foreground is loaded, `cps` is `true`,
    /// and `foreground.live_time <= 0.0`. When `log` is `true`, non-positive bins
    /// map to `f64::NAN`.
    pub fn get_foreground(&self, log: bool, cps: bool) -> Option<Array1<f64>> {
        let Some(fg) = self.foreground.as_ref() else {
            return Some(Array1::zeros(self.channels));
        };

        let y_data = if cps {
            if fg.live_time > 0.0 {
                fg.y_axis.mapv(|v| v / fg.live_time)
            } else {
                return None;
            }
        } else {
            fg.y_axis.clone()
        };

        if log {
            // NOTE: Map non-positive values to `NaN` rather than `-inf` so log
            // plots cleanly break across empty bins.
            Some(y_data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(y_data)
        }
    }

    /// Returns a shared reference to the assigned [`UniqueInstrument`], if any.
    pub const fn get_instrument(&self) -> Option<&Arc<UniqueInstrument>> {
        self.instrument.as_ref()
    }

    /// Creates an empty, uncalibrated [`Spectrum`] with `channels` bins and
    /// an identity channel axis `0..channels`.
    pub fn new(channels: usize, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            channels,
            remark: String::new(),
            connection: None,
            instrument_id: None,
            instrument_model: None,
            foreground: None,
            background: None,
            x_axis: Array1::from_iter((0..channels).map(|i| i as f64)),
            rois: HashMap::new(),
            color_foreground: Color::WHITE,
            color_background: Color::WHITE,
            calibration_coefficients: None,
            calibrated: false,
            fit_rois: true,
            show_in_plot: true,
            instrument: None,
        }
    }

    /// Removes the ROI keyed by `roi_tag`, if present.
    pub fn remove_roi(&mut self, roi_tag: &str) {
        self.rois.remove(roi_tag);
    }

    /// Replaces the background [`SpectrumData`] and optionally updates [`Self::color_background`].
    ///
    /// # Panics
    ///
    /// Panics if `spectrum.channels != self.channels`.
    pub fn set_background(&mut self, spectrum: SpectrumData, color: Option<Color>) {
        // INVARIANT: Background channel count must match `self.channels` so
        // element-wise background subtraction aligns bin-for-bin.
        assert_eq!(
            spectrum.channels, self.channels,
            "Number of channels in foreground does not match the number of \
             channels in attempted background! Foreground: {} channels, \
             Background: {} channels",
            self.channels, spectrum.channels
        );

        if let Some(c) = color {
            self.color_background = c;
        }

        self.background = Some(spectrum);
    }

    /// Replaces the foreground [`SpectrumData`] and optionally updates [`Self::color_foreground`].
    ///
    /// If `spectrum.instrument` is `None` and this spectrum already has an
    /// instrument assigned, the incoming data inherits a shared clone of it.
    ///
    /// # Panics
    ///
    /// Panics if `spectrum.channels != self.channels`.
    pub fn set_foreground(&mut self, mut spectrum: SpectrumData, color: Option<Color>) {
        // INVARIANT: Foreground channel count must match `self.channels` so
        // `x_axis` and background subtraction align bin-for-bin.
        assert_eq!(
            spectrum.channels, self.channels,
            "Number of channels in foreground does not match: {} vs {}",
            spectrum.channels, self.channels
        );

        // NOTE: Propagate the spectrum's instrument onto incoming data that
        // did not carry its own instrument reference.
        if spectrum.instrument.is_none()
            && let Some(inst) = &self.instrument
        {
            spectrum.instrument = Some(Arc::clone(inst));
        }

        if let Some(c) = color {
            self.color_foreground = c;
        }

        self.foreground = Some(spectrum);
    }

    /// Assigns `instrument` to this spectrum, wrapping it in an [`Arc`] for sharing.
    pub fn set_instrument(&mut self, instrument: UniqueInstrument) {
        self.instrument = Some(Arc::new(instrument));
    }

    /// Inserts or replaces an [`Roi`] keyed by `roi.tag`.
    pub fn set_roi(&mut self, roi: Roi) {
        self.rois.insert(roi.tag.clone(), roi);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instrument::GenericInstrument;
    use luracs_numerics::{BkgType, FitType};

    fn make_data(y: Vec<f64>, live_time: f64) -> SpectrumData {
        let channels = y.len();
        let total_counts = y.iter().sum::<f64>() as u64;
        SpectrumData {
            y_axis: Array1::from_vec(y),
            channels,
            total_counts,
            live_time,
            real_time: Some(live_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }
    }

    #[test]
    fn spectrum_background_subtraction_computes_cps_difference_and_fallback() {
        let mut spec = Spectrum::new(4, "BkgSubSpec");
        spec.set_foreground(make_data(vec![10.0, 20.0, 0.0, 40.0], 2.0), None);

        // Without background, falls back to foreground CPS.
        assert_eq!(
            spec.get_bkg_sub(false).unwrap().as_slice().unwrap(),
            &[5.0, 10.0, 0.0, 20.0]
        );

        spec.set_background(make_data(vec![2.0, 4.0, 0.0, 10.0], 2.0), None);
        assert_eq!(
            spec.get_bkg_sub(false).unwrap().as_slice().unwrap(),
            &[4.0, 8.0, 0.0, 15.0]
        );
        let sub_log = spec.get_bkg_sub(true).unwrap();
        assert!(sub_log[2].is_nan());
        assert!((sub_log[0] - 4.0_f64.log10()).abs() < 1e-12);
    }

    #[test]
    fn spectrum_calibration_updates_axis_and_channel_lookup() {
        let mut spec = Spectrum::new(4, "CalSpec");

        assert_eq!(spec.get_channel_from_energy(2.4), 2);
        spec.apply_calibration(vec![1.0, 0.0]); // identity -> calibrated stays false
        assert!(!spec.calibrated);
        assert_eq!(spec.get_channel_from_energy(2.4), 2);

        spec.apply_calibration(vec![10.0, 0.0]); // E = 10 * ch
        assert!(spec.calibrated);
        assert_eq!(spec.get_channel_from_energy(20.0), 2);
    }

    #[test]
    fn spectrum_empty_returns_zero_foreground_and_none_background() {
        let spec = Spectrum::new(4, "EmptySpec");

        assert_eq!(spec.channels, 4);
        assert_eq!(spec.x_axis.as_slice().unwrap(), &[0.0, 1.0, 2.0, 3.0]);
        assert_eq!(
            spec.get_foreground(false, false)
                .unwrap()
                .as_slice()
                .unwrap(),
            &[0.0; 4]
        );
        assert!(spec.get_background(false, false).is_none());
        assert!(spec.get_bkg_sub(false).is_none());
    }

    #[test]
    fn spectrum_foreground_and_background_counts_cps_and_log() {
        let mut spec = Spectrum::new(4, "RateSpec");
        spec.set_foreground(
            make_data(vec![10.0, 20.0, 0.0, 40.0], 2.0),
            Some(Color::RED),
        );
        spec.set_background(make_data(vec![2.0, 4.0, 0.0, 10.0], 2.0), Some(Color::BLUE));

        assert_eq!(spec.color_foreground, Color::RED);
        assert_eq!(spec.color_background, Color::BLUE);
        assert_eq!(
            spec.get_background(false, true)
                .unwrap()
                .as_slice()
                .unwrap(),
            &[1.0, 2.0, 0.0, 5.0]
        );

        let fg_log = spec.get_foreground(true, false).unwrap();
        assert!((fg_log[0] - 1.0).abs() < 1e-12);
        assert!(fg_log[2].is_nan());

        let bg_log = spec.get_background(true, false).unwrap();
        assert!(bg_log[2].is_nan());
        assert!((bg_log[3] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn spectrum_instrument_and_roi_lifecycle() {
        let mut spec = Spectrum::new(4, "MetaSpec");
        let inst = UniqueInstrument::from_template("Det-1", &GenericInstrument::default());
        spec.set_instrument(inst);
        spec.set_foreground(make_data(vec![1.0; 4], 1.0), None);

        assert!(spec.get_instrument().is_some());
        assert!(spec.foreground.as_ref().unwrap().instrument.is_some());

        let roi = Roi {
            tag: "r1".to_string(),
            alias: "Peak".to_string(),
            spectrum: "MetaSpec".to_string(),
            roi_bound: (1.0, 3.0),
            region_bound: (0.0, 4.0),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 2,
            fit: None,
            roi_counts: 0.0,
            live_time: 1.0,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        spec.set_roi(roi);
        assert!(spec.rois.contains_key("r1"));
        spec.remove_roi("r1");
        assert!(!spec.rois.contains_key("r1"));

        spec.clear_instrument();
        assert!(spec.get_instrument().is_none());
    }

    #[test]
    fn spectrum_zero_live_time_returns_none_for_cps() {
        let mut spec = Spectrum::new(4, "ZeroLt");
        spec.set_foreground(make_data(vec![1.0; 4], 0.0), None);
        spec.set_background(make_data(vec![1.0; 4], 0.0), None);

        assert!(spec.get_foreground(false, true).is_none());
        assert!(spec.get_background(false, true).is_none());
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_cps_and_bkg_sub_linear_invariants(
                fg_counts in prop::collection::vec(0.0_f64..1e6_f64, 1..64),
                fg_lt in 0.01_f64..1e4_f64,
                bg_lt in 0.01_f64..1e4_f64,
            ) {
                let n = fg_counts.len();
                let bg_counts: Vec<f64> = fg_counts.iter().map(|v| v * 0.25).collect();
                let mut spec = Spectrum::new(n, "PropSpec");
                spec.set_foreground(make_data(fg_counts.clone(), fg_lt), None);
                spec.set_background(make_data(bg_counts.clone(), bg_lt), None);

                let fg_cps = spec.get_foreground(false, true).unwrap();
                let bg_cps = spec.get_background(false, true).unwrap();
                let sub = spec.get_bkg_sub(false).unwrap();
                let fg_log = spec.get_foreground(true, false).unwrap();

                for i in 0..n {
                    prop_assert!((fg_cps[i] - fg_counts[i] / fg_lt).abs() <= 1e-9 * fg_cps[i].abs().max(1.0));
                    prop_assert!((bg_cps[i] - bg_counts[i] / bg_lt).abs() <= 1e-9 * bg_cps[i].abs().max(1.0));
                    prop_assert!((sub[i] - (fg_cps[i] - bg_cps[i])).abs() <= 1e-9 * sub[i].abs().max(1.0));
                    if fg_counts[i] > 0.0 {
                        prop_assert!((fg_log[i] - fg_counts[i].log10()).abs() < 1e-12);
                    } else {
                        prop_assert!(fg_log[i].is_nan());
                    }
                }
            }

            #[test]
            fn prop_linear_calibration_channel_round_trip(
                channels in 4_usize..256_usize,
                slope in 0.1_f64..10.0_f64,
                offset in -50.0_f64..50.0_f64,
            ) {
                let mut spec = Spectrum::new(channels, "CalProp");
                spec.apply_calibration(vec![slope, offset]);
                for ch in 0..channels {
                    let energy = slope.mul_add(ch as f64, offset);
                    let recovered = spec.get_channel_from_energy(energy);
                    // Allow ±1 channel only if floating-point truncation lands just below ch
                    prop_assert!(recovered.abs_diff(ch) <= 1, "ch={ch}, energy={energy}, recovered={recovered}");
                }
            }
        }
    }

    #[test]
    fn apply_calibration_detects_higher_degree_non_identity() {
        let mut spec = Spectrum::new(8, "QuadCal");
        spec.apply_calibration(vec![0.01, 1.0, 0.0]);
        assert!(spec.calibrated);

        spec.apply_calibration(vec![0.0, 1.0, 0.0]);
        assert!(!spec.calibrated);

        spec.apply_calibration(vec![1.0, 0.0]);
        assert!(!spec.calibrated);
    }
}
