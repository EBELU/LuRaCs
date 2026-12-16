//! Core region-of-interest ([`Roi`]) model and addressable fit/count metrics ([`CountField`]).

#[cfg(test)]
use std::str::FromStr;

use crate::nuclide::Emission;
use luracs_numerics::{BkgType, Fit, FitType, RoiWeighting};
use serde::{Deserialize, Serialize};

/// Region of interest on a gamma-ray spectrum, including fit configuration and results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Roi {
    /// Unique identifier for this ROI within its parent spectrum.
    pub tag: String,
    /// Human-readable display label (e.g., `"Cs-137"`).
    pub alias: String,
    /// Name of the spectrum this ROI belongs to.
    pub spectrum: String,
    /// Peak integration bounds `(lower, upper)` in x-axis units (channel or `keV`).
    // INVARIANT: `lower <= upper`, in the parent spectrum's x-axis unit (`keV` if calibrated, else raw channels).
    pub roi_bound: (f64, f64),
    /// Extended fitting region bounds `(lower, upper)` in x-axis units (channel or `keV`).
    pub region_bound: (f64, f64),
    /// Peak profile model used when fitting this ROI.
    pub fit_type: FitType,
    /// Continuum background model subtracted under the peak.
    pub bkg_type: BkgType,
    /// Number of channels on each side of the ROI used to estimate the background.
    pub bkg_est_channels: i32,
    /// Most recent peak fit result, or `None` if unfitted.
    pub fit: Option<Fit>,
    /// Gross integrated counts within [`Self::roi_bound`].
    pub roi_counts: f64,
    /// Acquisition live time in seconds (`s`) used for `counts/s` normalization.
    pub live_time: f64,
    /// Optional nuclide emission line assigned to this ROI.
    pub emission: Option<Emission>,
    /// Extensible key-value metadata preserved across serialization.
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// Whether overlapping regions should be merged into a multiplet fit.
    pub merge: bool,
    /// Whether the ROI bounds may be dragged interactively in the plot.
    pub movable: bool,
    /// Statistical weighting scheme applied during peak fitting.
    #[serde(default)]
    pub weighting: RoiWeighting,
    /// Optional owning spectrum name when an ROI is projected onto another spectrum.
    pub owner_spectrum: Option<String>,
}

/// Typed selector for scalar quantities readable via [`Roi::get_count_data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountField {
    /// Gross integrated counts inside `roi_bound`.
    RoiCounts,
    /// Fitted peak amplitude (`A`).
    A,
    /// 1-sigma uncertainty of the fitted peak amplitude (`A_err`).
    AErr,
    /// Fitted gross area (`G`).
    G,
    /// 1-sigma uncertainty of the fitted gross area (`G_err`).
    GErr,
    /// Fitted background area (`B`).
    B,
    /// 1-sigma uncertainty of the fitted background area (`B_err`).
    BErr,
    /// Fitted net peak area (`N = G - B`).
    N,
    /// 1-sigma uncertainty of the fitted net peak area (`N_err`).
    NErr,
    /// Analytical integral of the fitted peak shape (`peak_area`).
    PeakArea,
    /// 1-sigma uncertainty of [`Self::PeakArea`] (`peak_area_err`).
    PeakAreaErr,
    /// Fitted peak centroid (`mu`) in x-axis units.
    Mu,
    /// 1-sigma uncertainty of [`Self::Mu`] (`mu_err`).
    MuErr,
    /// Fitted Gaussian standard deviation (`sigma`) in x-axis units.
    Sigma,
    /// 1-sigma uncertainty of [`Self::Sigma`] (`sigma_err`).
    SigmaErr,
    /// Fitted full width at half maximum (`fwhm`) in x-axis units.
    Fwhm,
    /// 1-sigma uncertainty of [`Self::Fwhm`] (`fwhm_err`).
    FwhmErr,
    /// Lower bound of the fitted ROI (`lower`) in x-axis units.
    Lower,
    /// Upper bound of the fitted ROI (`upper`) in x-axis units.
    Upper,
    /// Lower bound of the full fitting region (`region_lower`) in x-axis units.
    RegionLower,
    /// Upper bound of the full fitting region (`region_upper`) in x-axis units.
    RegionUpper,
    /// Reduced chi-squared goodness-of-fit statistic (`reduced_chisq`).
    ReducedChisq,
    /// Chi-squared goodness-of-fit p-value (`p_value`).
    PValue,
}

impl CountField {
    /// Returns `true` if this field is a count quantity that divides by `live_time` when `cps` is requested.
    pub const fn is_count(self) -> bool {
        use CountField::*;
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
    /// Returns the requested [`CountField`] value, optionally normalized to `counts/s`.
    ///
    /// When `cps` is `true`, count-valued fields (those where [`CountField::is_count`]
    /// is `true`) are divided by [`Self::live_time`]. Returns `None` if `cps` is `true`
    /// and `live_time == 0.0`, or if a fit-dependent field is requested when [`Self::fit`]
    /// (or the specific optional statistic) is `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::{CountField, Roi};
    /// use luracs_numerics::{BkgType, FitType, RoiWeighting};
    ///
    /// let roi = Roi {
    ///     tag: "r1".to_string(),
    ///     alias: "Cs-137".to_string(),
    ///     spectrum: "sample".to_string(),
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
    /// assert_eq!(roi.get_count_data(CountField::Mu, false), None);
    /// ```
    pub fn get_count_data(&self, field: CountField, cps: bool) -> Option<f64> {
        // NOTE: Reject `cps` when `live_time == 0.0` even for non-count fields (e.g. `Mu`, `Fwhm`)
        // so callers receive a uniform invalid-rate signal.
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
