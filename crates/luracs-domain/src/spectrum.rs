//! Gamma-ray spectrum containers ([`Spectrum`] and [`SpectrumData`]) with calibration and ROI storage.

use std::collections::HashMap;
use std::sync::Arc;

use crate::Color;
use ndarray::Array1;

use super::instrument::UniqueInstrument;
use super::roi::Roi;
use luracs_numerics::{interp, polyval};

/// Raw channel counts and acquisition metadata for one foreground or background spectrum.
#[derive(Debug, Clone)]
pub struct SpectrumData {
    /// Channel count histogram of length [`Self::channels`].
    pub y_axis: Array1<f64>,
    /// Number of MCA channels.
    pub channels: usize,
    /// Sum of counts accumulated across all channels.
    pub total_counts: u64,
    /// Detector live time in seconds (`s`).
    pub live_time: f64,
    /// Elapsed wall-clock (real) time in seconds (`s`), if recorded.
    pub real_time: Option<f64>,
    /// Mean dose rate reported by the detector, if available.
    pub avg_dose_rate: Option<f64>,
    /// Mean count rate in `counts/s` reported by the detector, if available.
    pub avg_cps: Option<f64>,
    /// Acquisition start timestamp, if recorded.
    pub start_date: Option<jiff::ZonedDateTime>,
    /// Acquisition end timestamp, if recorded.
    pub end_date: Option<jiff::ZonedDateTime>,
    /// Optional label identifying this spectrum measurement.
    pub spectrum_name: Option<String>,
    /// Shared instrument reference so multiple spectra can point at the same detector.
    pub instrument: Option<Arc<UniqueInstrument>>,
}

/// Complete gamma-ray spectrum combining foreground/background data, energy calibration, ROIs, and display settings.
#[derive(Debug, Clone)]
pub struct Spectrum {
    /// Display name or identifier of the spectrum.
    pub name: String,
    /// Fixed number of MCA channels expected for foreground and background histograms.
    pub channels: usize,
    /// Free-text user remarks.
    pub remark: String,

    /// Acquisition source or device connection identifier, if live-acquired.
    pub connection: Option<String>,
    /// Serial number or unique identifier of the recording instrument.
    pub instrument_id: Option<String>,
    /// Model designation of the recording instrument.
    pub instrument_model: Option<String>,

    /// Foreground measurement data, if loaded.
    pub foreground: Option<SpectrumData>,
    /// Background measurement data, if loaded.
    pub background: Option<SpectrumData>,
    /// X-axis coordinates per channel: channel indices when uncalibrated, or energies in `keV` when calibrated.
    pub x_axis: Array1<f64>,

    /// Regions of interest keyed by [`Roi::tag`].
    pub rois: HashMap<String, Roi>,

    /// Plot line color for the foreground trace.
    pub color_foreground: Color,
    /// Plot line color for the background trace.
    pub color_background: Color,

    /// Energy calibration polynomial coefficients `[a_n, a_{n-1}, ..., a_0]` mapping channel to `keV`.
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Whether [`Self::x_axis`] represents a non-identity energy calibration in `keV`.
    pub calibrated: bool,

    /// Whether ROIs on this spectrum should be automatically fitted.
    pub fit_rois: bool,
    /// Whether this spectrum is currently visible in the plot.
    pub show_in_plot: bool,

    /// Shared instrument reference (cheap to clone across spectra).
    pub instrument: Option<Arc<UniqueInstrument>>,
}

impl Spectrum {
    /// Creates an empty, uncalibrated spectrum with `channels` bins and display `name`.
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

    /// Attaches `spectrum` as the foreground data and optionally updates [`Self::color_foreground`].
    ///
    /// If `spectrum.instrument` is `None` and `self.instrument` is set, the
    /// foreground adopts a shared reference to `self.instrument`.
    ///
    /// # Panics
    ///
    /// Panics if `spectrum.channels != self.channels`.
    pub fn set_foreground(&mut self, mut spectrum: SpectrumData, color: Option<Color>) {
        // INVARIANT: `x_axis`, `foreground.y_axis`, and `background.y_axis` must all
        // have length `self.channels` so element-wise operations (e.g., `fg - bg`) match.
        assert_eq!(
            spectrum.channels, self.channels,
            "Number of channels in foreground does not match: {} vs {}",
            spectrum.channels, self.channels
        );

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

    /// Attaches `spectrum` as the background data and optionally updates [`Self::color_background`].
    ///
    /// # Panics
    ///
    /// Panics if `spectrum.channels != self.channels`.
    pub fn set_background(&mut self, spectrum: SpectrumData, color: Option<Color>) {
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

    /// Applies an energy calibration polynomial mapping channel indices to `keV`.
    ///
    /// `coefficients` are ordered highest degree first (`[a_n, a_{n-1}, ..., a_0]`),
    /// matching `NumPy`'s `polyval` convention.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::Spectrum;
    ///
    /// let mut spec = Spectrum::new(4, "cal");
    /// spec.apply_calibration(vec![2.5, 10.0]); // E (keV) = 2.5 * ch + 10
    /// assert!(spec.calibrated);
    /// assert_eq!(spec.x_axis[2], 15.0);
    /// ```
    pub fn apply_calibration(&mut self, coefficients: Vec<f64>) {
        self.x_axis =
            Array1::from_iter((0..self.channels).map(|i| polyval(&coefficients, i as f64)));

        let len = coefficients.len();
        // INVARIANT: `coefficients` are ordered descending (`[a_n, ..., a_1, a_0]`),
        // so the identity map `E(ch) = ch` has `a_0 == 0`, `a_1 == 1`, and higher terms `0`.
        let is_identity = len >= 2
            && coefficients[len - 1] == 0.0
            && coefficients[len - 2] == 1.0
            && coefficients[..len - 2].iter().all(|&c| c == 0.0);
        self.calibrated = !is_identity;
        self.calibration_coefficients = Some(coefficients);
    }

    /// Returns the foreground channel values in counts or `counts/s`, optionally base-10 log-scaled.
    ///
    /// Returns an array of zeros if no foreground is loaded. Returns `None` when
    /// `cps` is `true` and foreground `live_time` is not positive. Non-positive
    /// entries become `f64::NAN` when `log` is `true`.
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
            // NOTE: Map non-positive values to `NaN` (not `-inf`) so log-scale plots
            // leave gaps instead of distorting y-axis auto-ranging.
            Some(y_data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(y_data)
        }
    }

    /// Returns the background channel values in counts or `counts/s`, optionally base-10 log-scaled.
    ///
    /// Returns `None` if no background is loaded, or if `cps` is `true` and
    /// background `live_time` is not positive. Non-positive entries become
    /// `f64::NAN` when `log` is `true`.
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
            Some(bkg_y_data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(bkg_y_data)
        }
    }

    /// Returns the background-subtracted spectrum in `counts/s`, optionally base-10 log-scaled.
    ///
    /// Returns `None` if no foreground is loaded or if either active live time is
    /// not positive. When no background is attached, falls back to linear
    /// foreground `counts/s` (without applying `log`).
    pub fn get_bkg_sub(&self, log: bool) -> Option<Array1<f64>> {
        self.foreground.as_ref()?;

        if self.background.is_none() {
            // NOTE: Missing background intentionally falls back to linear foreground CPS
            // (ignoring `log`).
            return self.get_foreground(false, true);
        }

        // NOTE: Subtract in CPS so foreground and background with differing live times
        // remain comparable before optional log10 scaling.
        let fg = self.get_foreground(false, true)?;
        let bg = self.get_background(false, true)?;
        let data = fg - bg;

        if log {
            Some(data.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
        } else {
            Some(data)
        }
    }

    /// Inserts or replaces an [`Roi`] keyed by its [`Roi::tag`].
    pub fn set_roi(&mut self, roi: Roi) {
        self.rois.insert(roi.tag.clone(), roi);
    }

    /// Removes the [`Roi`] with tag `roi_tag`, if present.
    pub fn remove_roi(&mut self, roi_tag: &str) {
        self.rois.remove(roi_tag);
    }

    /// Associates a [`UniqueInstrument`] with this spectrum.
    pub fn set_instrument(&mut self, instrument: UniqueInstrument) {
        self.instrument = Some(Arc::new(instrument));
    }

    /// Returns the associated [`UniqueInstrument`], if one is set.
    pub const fn get_instrument(&self) -> Option<&Arc<UniqueInstrument>> {
        self.instrument.as_ref()
    }

    /// Clears the associated instrument from this spectrum.
    pub fn clear_instrument(&mut self) {
        self.instrument = None;
    }

    /// Maps an energy `e_kev` in `keV` to the nearest channel index via inverse interpolation.
    ///
    /// If the spectrum is uncalibrated, rounds `e_kev` directly to a channel index.
    pub fn get_channel_from_energy(&self, e_kev: f64) -> usize {
        let Some(coeffs) = self.calibration_coefficients.as_ref() else {
            return e_kev.round() as usize;
        };

        if !self.calibrated {
            return e_kev.round() as usize;
        }

        let channels: Vec<f64> = (0..self.channels).map(|i| i as f64).collect();
        let energies: Vec<f64> = channels.iter().map(|&ch| polyval(coeffs, ch)).collect();

        // INVARIANT: `interp` binary-searches `energies` (requiring monotonic non-decreasing
        // calibration) and clamps out-of-range inputs to `[0, channels - 1]`; `as usize` truncates.
        interp(e_kev, &energies, &channels) as usize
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
    fn spectrum_zero_live_time_returns_none_for_cps() {
        let mut spec = Spectrum::new(4, "ZeroLt");
        spec.set_foreground(make_data(vec![1.0; 4], 0.0), None);
        spec.set_background(make_data(vec![1.0; 4], 0.0), None);

        assert!(spec.get_foreground(false, true).is_none());
        assert!(spec.get_background(false, true).is_none());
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
