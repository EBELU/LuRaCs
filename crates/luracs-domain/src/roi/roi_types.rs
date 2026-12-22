//! Core region-of-interest ([`Roi`]) model and queryable [`CountField`] selector.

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
    /// One-sigma uncertainty on the fitted peak amplitude (`A_err`).
    AErr,
    /// Fitted peak amplitude (`A`).
    Amplitude,
    /// One-sigma uncertainty on background counts (`B_err`).
    BErr,
    /// Estimated continuum background counts under the peak (`B`).
    Background,
    /// Fitted full width at half maximum (`fwhm`) in `x_axis` units.
    Fwhm,
    /// One-sigma uncertainty on `fwhm` (`fwhm_err`).
    FwhmErr,
    /// One-sigma uncertainty on gross counts (`G_err`).
    GErr,
    /// Gross counts in the fitted peak region (`G`).
    Gross,
    /// Lower bound of the fitted ROI window in `x_axis` units.
    Lower,
    /// Fitted peak centroid (`mu`) in the spectrum's `x_axis` units (channels or `keV`).
    Mu,
    /// One-sigma uncertainty on the fitted peak centroid (`mu_err`).
    MuErr,
    /// One-sigma uncertainty on net counts (`N_err`).
    NErr,
    /// Net counts above background (`N = G - B`).
    Net,
    /// Goodness-of-fit p-value derived from chi-squared and degrees of freedom.
    PValue,
    /// Fitted analytical peak area.
    PeakArea,
    /// One-sigma uncertainty on the fitted peak area.
    PeakAreaErr,
    /// Reduced chi-squared statistic (`chi^2 / dof`) of the fit.
    ReducedChisq,
    /// Lower bound of the wider fitting/continuum region in `x_axis` units.
    RegionLower,
    /// Upper bound of the wider fitting/continuum region in `x_axis` units.
    RegionUpper,
    /// Raw integrated counts inside the ROI bounds.
    RoiCounts,
    /// Fitted Gaussian standard deviation (`sigma`) in `x_axis` units.
    Sigma,
    /// One-sigma uncertainty on `sigma` (`sigma_err`).
    SigmaErr,
    /// Upper bound of the fitted ROI window in `x_axis` units.
    Upper,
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
    /// Human-readable display label (e.g. `"Cs-137 662 keV"`).
    pub alias: String,
    /// Number of edge channels on each side used for continuum estimation.
    pub bkg_est_channels: i32,
    /// Continuum background model used beneath the peak.
    pub bkg_type: BkgType,
    /// Optional nuclide emission line assigned to this peak.
    pub emission: Option<Emission>,
    /// Most recent fit result, or `None` if unfitted.
    pub fit: Option<Fit>,
    /// Peak shape model used when fitting this ROI.
    pub fit_type: FitType,
    /// Acquisition live time in seconds (`s`) used to convert counts to `counts/s`.
    pub live_time: f64,
    /// Whether adjacent overlapping ROIs may be merged into a multiplet fit.
    pub merge: bool,
    /// Arbitrary JSON metadata attached to the ROI.
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// Whether the user can drag this ROI interactively on the spectrum plot.
    pub movable: bool,
    /// Optional owning spectrum name when this ROI is shared across views.
    pub owner_spectrum: Option<String>,
    /// Extended fitting region `(lower, upper)` including continuum wings, in `x_axis` units.
    pub region_bound: (f64, f64),
    /// Primary ROI interval `(lower, upper)` in the spectrum's `x_axis` units (channels or `keV`).
    pub roi_bound: (f64, f64),
    /// Integrated gross counts within [`Self::roi_bound`].
    pub roi_counts: f64,
    /// Name of the spectrum this ROI belongs to.
    pub spectrum: String,
    /// Unique identifier key for this ROI within its parent spectrum.
    pub tag: String,
    /// Statistical weighting scheme applied during peak fitting.
    #[serde(default)]
    pub weighting: RoiWeighting,
}

impl CountField {
    /// Returns `true` for count-valued fields that scale by `1 / live_time` when
    /// queried in counts per second (`cps == true`).
    #[must_use]
    pub const fn is_count(self) -> bool {
        // NOTE: Only count-like quantities scale with live time; axis coordinates
        // (mu, sigma, fwhm, bounds) and goodness-of-fit metrics remain unscaled.
        matches!(
            self,
            Self::RoiCounts
                | Self::Amplitude
                | Self::AErr
                | Self::Gross
                | Self::GErr
                | Self::Background
                | Self::BErr
                | Self::Net
                | Self::NErr
                | Self::PeakArea
                | Self::PeakAreaErr
        )
    }
}

impl FromStr for CountField {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text {
            "roi_counts" => Self::RoiCounts,
            "A" => Self::Amplitude,
            "A_err" => Self::AErr,
            "G" => Self::Gross,
            "G_err" => Self::GErr,
            "B" => Self::Background,
            "B_err" => Self::BErr,
            "N" => Self::Net,
            "N_err" => Self::NErr,
            "peak_area" => Self::PeakArea,
            "peak_area_err" => Self::PeakAreaErr,
            "mu" => Self::Mu,
            "mu_err" => Self::MuErr,
            "sigma" => Self::Sigma,
            "sigma_err" => Self::SigmaErr,
            "fwhm" => Self::Fwhm,
            "fwhm_err" => Self::FwhmErr,
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            "region_lower" => Self::RegionLower,
            "region_upper" => Self::RegionUpper,
            "reduced_chisq" => Self::ReducedChisq,
            "p_value" => Self::PValue,
            other => return Err(format!("invalid ROI field: {other}")),
        })
    }
}

impl Roi {
    /// Queries a scalar metric identified by `field`, optionally normalized to counts per second.
    ///
    /// Returns `None` when `cps` is `true` and `self.live_time == 0.0`, or when
    /// `field` requires a fit result (or optional fit statistic) that is absent.
    #[must_use]
    pub fn get_count_data(&self, field: CountField, cps: bool) -> Option<f64> {
        if cps && self.live_time == 0.0_f64 {
            return None;
        }

        let fit = self.fit.as_ref();

        let raw = match field {
            CountField::RoiCounts => self.roi_counts,

            CountField::Amplitude => fit?.amplitude(),
            CountField::AErr => fit?.a_err(),
            CountField::Gross => fit?.gross_counts,
            CountField::GErr => fit?.g_err,
            CountField::Background => fit?.bkg_counts,
            CountField::BErr => fit?.b_err,
            CountField::Net => fit?.n,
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
    fn count_field_from_str_and_get_count_data() {
        let all_fields = [
            ("roi_counts", CountField::RoiCounts, true),
            ("A", CountField::Amplitude, true),
            ("A_err", CountField::AErr, true),
            ("G", CountField::Gross, true),
            ("G_err", CountField::GErr, true),
            ("B", CountField::Background, true),
            ("B_err", CountField::BErr, true),
            ("N", CountField::Net, true),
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

        for (field_name, expected, is_cnt) in all_fields {
            let parsed = CountField::from_str(field_name).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(parsed.is_count(), is_cnt);
        }
        drop(CountField::from_str("bogus").unwrap_err());

        let fit = Fit {
            region_lower: Some(600.0_f64),
            region_upper: Some(720.0_f64),
            lower: 640.0_f64,
            upper: 680.0_f64,
            peak: PeakShape::Gaussian {
                amplitude: 50.0_f64,
                amplitude_err: 2.0_f64,
                center: 661.7_f64,
                center_err: 0.1_f64,
                sigma: 4.0_f64,
                sigma_err: 0.2_f64,
            },
            continuum: ContinuumShape::None,
            quality: FitQuality {
                reduced_chisq: Some(1.1_f64),
                p_value: Some(0.35_f64),
                dof: 16,
                ..FitQuality::default()
            },
            bkg_est_channels: 3,
            gross_counts: 200.0_f64,
            bkg_counts: 40.0_f64,
            n: 160.0_f64,
            peak_area: 160.0_f64,
            g_err: 14.0_f64,
            b_err: 6.0_f64,
            n_err: 15.0_f64,
            peak_area_err: 15.0_f64,
        };

        let mut roi = Roi {
            tag: "r1".to_owned(),
            alias: "Cs137".to_owned(),
            spectrum: "s1".to_owned(),
            roi_bound: (640.0_f64, 680.0_f64),
            region_bound: (600.0_f64, 720.0_f64),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: Some(fit),
            roi_counts: 200.0_f64,
            live_time: 10.0_f64,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };

        for (_, field, is_cnt) in all_fields {
            let raw = roi.get_count_data(field, false).unwrap();
            let cps_val = roi.get_count_data(field, true).unwrap();
            if is_cnt {
                assert!((cps_val - raw / 10.0_f64).abs() < 1.0e-12_f64);
            } else {
                assert!((cps_val - raw).abs() < 1.0e-12_f64);
            }
        }

        // Zero live_time -> None when cps == true
        roi.live_time = 0.0_f64;
        assert!(roi.get_count_data(CountField::RoiCounts, true).is_none());

        // No fit -> fit fields return None
        roi.fit = None;
        assert!(roi.get_count_data(CountField::Amplitude, false).is_none());
        assert_eq!(
            roi.get_count_data(CountField::RoiCounts, false),
            Some(200.0_f64)
        );
    }
}
