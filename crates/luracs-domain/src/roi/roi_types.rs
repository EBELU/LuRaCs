//! Core region-of-interest ([`Roi`]) model and queryable [`CountField`] selector.

#[cfg(test)]
use std::str::FromStr;

use crate::nuclide::Emission;
use luracs_numerics::{BkgType, Fit, FitType, RoiWeighting};
use serde::{Deserialize, Serialize};

/// Typed field selector for [`Roi::get_count_data`].
///
/// Count-like variants ([`CountField::is_count`]) are divided by `live_time`
/// when `cps == true`; axis-coordinate and goodness-of-fit variants are returned
/// unscaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountField {
    /// Raw integrated counts inside the ROI bounds.
    RoiCounts,
    /// Fitted peak amplitude (`A`).
    A,
    /// One-sigma uncertainty on the fitted peak amplitude (`A_err`).
    AErr,
    /// Gross counts in the fitted peak region (`G`).
    G,
    /// One-sigma uncertainty on gross counts (`G_err`).
    GErr,
    /// Estimated continuum background counts under the peak (`B`).
    B,
    /// One-sigma uncertainty on background counts (`B_err`).
    BErr,
    /// Net counts above background (`N = G - B`).
    N,
    /// One-sigma uncertainty on net counts (`N_err`).
    NErr,
    /// Fitted analytical peak area.
    PeakArea,
    /// One-sigma uncertainty on the fitted peak area.
    PeakAreaErr,
    /// Fitted peak centroid (`mu`) in the spectrum's `x_axis` units (channels or `keV`).
    Mu,
    /// One-sigma uncertainty on the fitted peak centroid (`mu_err`).
    MuErr,
    /// Fitted Gaussian standard deviation (`sigma`) in `x_axis` units.
    Sigma,
    /// One-sigma uncertainty on `sigma` (`sigma_err`).
    SigmaErr,
    /// Fitted full width at half maximum (`fwhm`) in `x_axis` units.
    Fwhm,
    /// One-sigma uncertainty on `fwhm` (`fwhm_err`).
    FwhmErr,
    /// Lower bound of the fitted ROI window in `x_axis` units.
    Lower,
    /// Upper bound of the fitted ROI window in `x_axis` units.
    Upper,
    /// Lower bound of the wider fitting/continuum region in `x_axis` units.
    RegionLower,
    /// Upper bound of the wider fitting/continuum region in `x_axis` units.
    RegionUpper,
    /// Reduced chi-squared statistic (`chi^2 / dof`) of the fit.
    ReducedChisq,
    /// Goodness-of-fit p-value derived from chi-squared and degrees of freedom.
    PValue,
}

/// Region of interest defined on a [`crate::Spectrum`] for peak integration and fitting.
///
/// Bounds (`roi_bound` and `region_bound`) are stored as `(lower, upper)` pairs
/// in the owning spectrum's `x_axis` units (channel index when uncalibrated, or
/// `keV` when calibrated).
///
/// # Examples
///
/// ```
/// use luracs_domain::{CountField, Roi};
/// use luracs_numerics::{BkgType, FitType, RoiWeighting};
///
/// let roi = Roi {
///     tag: "cs137".into(),
///     alias: "Cs-137 662 keV".into(),
///     spectrum: "sample".into(),
///     roi_bound: (640.0, 680.0),
///     region_bound: (600.0, 720.0),
///     fit_type: FitType::Gaussian,
///     bkg_type: BkgType::Linear,
///     bkg_est_channels: 3,
///     fit: None,
///     roi_counts: 200.0,
///     live_time: 10.0,
///     emission: None,
///     meta: serde_json::Map::new(),
///     merge: false,
///     movable: true,
///     weighting: RoiWeighting::PoissonSigma,
///     owner_spectrum: None,
/// };
///
/// assert_eq!(roi.get_count_data(CountField::RoiCounts, false), Some(200.0));
/// assert_eq!(roi.get_count_data(CountField::RoiCounts, true), Some(20.0));
/// assert_eq!(roi.get_count_data(CountField::PeakArea, false), None);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Roi {
    /// Unique identifier key for this ROI within its parent spectrum.
    pub tag: String,
    /// Human-readable display label (e.g. `"Cs-137 662 keV"`).
    pub alias: String,
    /// Name of the spectrum this ROI belongs to.
    pub spectrum: String,
    /// Primary ROI interval `(lower, upper)` in the spectrum's `x_axis` units (channels or `keV`).
    pub roi_bound: (f64, f64),
    /// Extended fitting region `(lower, upper)` including continuum wings, in `x_axis` units.
    pub region_bound: (f64, f64),
    /// Peak shape model used when fitting this ROI.
    pub fit_type: FitType,
    /// Continuum background model used beneath the peak.
    pub bkg_type: BkgType,
    /// Number of edge channels on each side used for continuum estimation.
    pub bkg_est_channels: i32,
    /// Most recent fit result, or `None` if unfitted.
    pub fit: Option<Fit>,
    /// Integrated gross counts within [`Self::roi_bound`].
    pub roi_counts: f64,
    /// Acquisition live time in seconds (`s`) used to convert counts to `counts/s`.
    pub live_time: f64,
    /// Optional nuclide emission line assigned to this peak.
    pub emission: Option<Emission>,
    /// Arbitrary JSON metadata attached to the ROI.
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// Whether adjacent overlapping ROIs may be merged into a multiplet fit.
    pub merge: bool,
    /// Whether the user can drag this ROI interactively on the spectrum plot.
    pub movable: bool,
    /// Statistical weighting scheme applied during peak fitting.
    #[serde(default)]
    pub weighting: RoiWeighting,
    /// Optional owning spectrum name when this ROI is shared across views.
    pub owner_spectrum: Option<String>,
}

impl CountField {
    /// Returns `true` for count-valued fields that scale by `1 / live_time` when
    /// queried in counts per second (`cps == true`).
    pub const fn is_count(self) -> bool {
        use CountField::*;
        // NOTE: Only count-like quantities scale with live time; axis coordinates
        // (mu, sigma, fwhm, bounds) and goodness-of-fit metrics remain unscaled.
        matches!(
            self,
            RoiCounts | A | AErr | G | GErr | B | BErr | N | NErr | PeakArea | PeakAreaErr
        )
    }
}

impl std::str::FromStr for CountField {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        use CountField::*;
        Ok(match s {
            "roi_counts" => RoiCounts,
            "A" => A,
            "A_err" => AErr,
            "G" => G,
            "G_err" => GErr,
            "B" => B,
            "B_err" => BErr,
            "N" => N,
            "N_err" => NErr,
            "peak_area" => PeakArea,
            "peak_area_err" => PeakAreaErr,
            "mu" => Mu,
            "mu_err" => MuErr,
            "sigma" => Sigma,
            "sigma_err" => SigmaErr,
            "fwhm" => Fwhm,
            "fwhm_err" => FwhmErr,
            "lower" => Lower,
            "upper" => Upper,
            "region_lower" => RegionLower,
            "region_upper" => RegionUpper,
            "reduced_chisq" => ReducedChisq,
            "p_value" => PValue,
            other => return Err(format!("invalid ROI field: {other}")),
        })
    }
}

impl Roi {
    /// Queries a scalar metric identified by `field`, optionally normalized to counts per second.
    ///
    /// Returns `None` when `cps` is `true` and `self.live_time == 0.0`, or when
    /// `field` requires a fit result (or optional fit statistic) that is absent.
    pub fn get_count_data(&self, field: CountField, cps: bool) -> Option<f64> {
        if cps && self.live_time == 0.0 {
            return None;
        }

        let fit = self.fit.as_ref();

        let raw = match field {
            CountField::RoiCounts => self.roi_counts,

            CountField::A => fit?.a(),
            CountField::AErr => fit?.a_err(),
            CountField::G => fit?.g,
            CountField::GErr => fit?.g_err,
            CountField::B => fit?.b,
            CountField::BErr => fit?.b_err,
            CountField::N => fit?.n,
            CountField::NErr => fit?.n_err,
            CountField::PeakArea => fit?.peak_area,
            CountField::PeakAreaErr => fit?.peak_area_err,

            CountField::Mu => fit?.mu(),
            CountField::MuErr => fit?.mu_err(),
            CountField::Sigma => fit?.sigma(),
            CountField::SigmaErr => fit?.sigma_err(),
            CountField::Fwhm => fit?.fwhm(),
            CountField::FwhmErr => fit?.fwhm_err(),

            CountField::Lower => fit?.lower,
            CountField::Upper => fit?.upper,
            CountField::RegionLower => fit?.region_lower?,
            CountField::RegionUpper => fit?.region_upper?,
            CountField::ReducedChisq => fit?.quality.reduced_chisq?,
            CountField::PValue => fit?.quality.p_value?,
        };

        Some(if cps && field.is_count() {
            raw / self.live_time
        } else {
            raw
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_numerics::{ContinuumShape, FitQuality, PeakShape};

    #[test]
    fn test_count_field_from_str_and_get_count_data() {
        let all_fields = [
            ("roi_counts", CountField::RoiCounts, true),
            ("A", CountField::A, true),
            ("A_err", CountField::AErr, true),
            ("G", CountField::G, true),
            ("G_err", CountField::GErr, true),
            ("B", CountField::B, true),
            ("B_err", CountField::BErr, true),
            ("N", CountField::N, true),
            ("N_err", CountField::NErr, true),
            ("peak_area", CountField::PeakArea, true),
            ("peak_area_err", CountField::PeakAreaErr, true),
            ("mu", CountField::Mu, false),
            ("mu_err", CountField::MuErr, false),
            ("sigma", CountField::Sigma, false),
            ("sigma_err", CountField::SigmaErr, false),
            ("fwhm", CountField::Fwhm, false),
            ("fwhm_err", CountField::FwhmErr, false),
            ("lower", CountField::Lower, false),
            ("upper", CountField::Upper, false),
            ("region_lower", CountField::RegionLower, false),
            ("region_upper", CountField::RegionUpper, false),
            ("reduced_chisq", CountField::ReducedChisq, false),
            ("p_value", CountField::PValue, false),
        ];

        for (s, expected, is_cnt) in all_fields {
            let parsed = CountField::from_str(s).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(parsed.is_count(), is_cnt);
        }
        assert!(CountField::from_str("bogus").is_err());

        let fit = Fit {
            region_lower: Some(600.0),
            region_upper: Some(720.0),
            lower: 640.0,
            upper: 680.0,
            peak: PeakShape::Gaussian {
                amplitude: 50.0,
                amplitude_err: 2.0,
                center: 661.7,
                center_err: 0.1,
                sigma: 4.0,
                sigma_err: 0.2,
            },
            continuum: ContinuumShape::None,
            quality: FitQuality {
                reduced_chisq: Some(1.1),
                p_value: Some(0.35),
                dof: 16,
                ..FitQuality::default()
            },
            bkg_est_channels: 3,
            g: 200.0,
            b: 40.0,
            n: 160.0,
            peak_area: 160.0,
            g_err: 14.0,
            b_err: 6.0,
            n_err: 15.0,
            peak_area_err: 15.0,
        };

        let mut roi = Roi {
            tag: "r1".to_string(),
            alias: "Cs137".to_string(),
            spectrum: "s1".to_string(),
            roi_bound: (640.0, 680.0),
            region_bound: (600.0, 720.0),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: Some(fit),
            roi_counts: 200.0,
            live_time: 10.0,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };

        for (_, f, is_cnt) in all_fields {
            let raw = roi.get_count_data(f, false).unwrap();
            let cps_val = roi.get_count_data(f, true).unwrap();
            if is_cnt {
                assert!((cps_val - raw / 10.0).abs() < 1e-12);
            } else {
                assert!((cps_val - raw).abs() < 1e-12);
            }
        }

        // Zero live_time -> None when cps == true
        roi.live_time = 0.0;
        assert!(roi.get_count_data(CountField::RoiCounts, true).is_none());

        // No fit -> fit fields return None
        roi.fit = None;
        assert!(roi.get_count_data(CountField::A, false).is_none());
        assert_eq!(
            roi.get_count_data(CountField::RoiCounts, false),
            Some(200.0)
        );
    }
}
