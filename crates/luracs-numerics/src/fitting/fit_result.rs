//! Serializable ROI peak-fit parameter types, continuum models, and goodness-of-fit diagnostics.

use std::fmt;
use std::str::FromStr;

use rslmfit::Component;
use rslmfit::models::{Bortel, ErfcStep, Gaussian};
use serde::{Deserialize, Serialize};

use crate::helpers::polyval;

/// Peak profile model used during ROI fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitType {
    /// No analytical peak profile fitted (gross/net sum only).
    None,
    /// Symmetric Gaussian profile parameterized by `(amplitude, center, sigma)`.
    Gaussian,
    /// Low-energy-tailed Bortel skewed-Gaussian profile parameterized by `(area, center, sigma, tau)`.
    SkewedGaussian,
}

impl FromStr for FitType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "None" => Ok(Self::None),
            "Gaussian" => Ok(Self::Gaussian),
            "SkewedGaussian" | "Bortel" => Ok(Self::SkewedGaussian),
            _ => Err(format!("unknown FitType: {s}")),
        }
    }
}

/// Continuum background model subtracted or jointly fitted beneath ROI peaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BkgType {
    /// Zero continuum baseline.
    None,
    /// Linear continuum `c_1 * x + c_0`.
    Linear,
    /// Quadratic continuum `c_2 * x^2 + c_1 * x + c_0`.
    Quadratic,
    /// Linear continuum plus a complementary-error-function (`ErfcStep`) step across the peak.
    Stepped,
}

impl FromStr for BkgType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "None" => Ok(Self::None),
            "Linear" => Ok(Self::Linear),
            "Quadratic" => Ok(Self::Quadratic),
            "Stepped" | "ErfcStep" => Ok(Self::Stepped),
            _ => Err(format!("unknown BkgType: {s}")),
        }
    }
}

/// Statistical weighting / objective mode for ROI peak fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RoiWeighting {
    /// Ordinary unweighted least squares.
    #[default]
    Unweighted,
    /// Inverse-variance chi-squared weighting (`sigma_i = sqrt(y_i)` or foreground+background propagated `sigma_i`).
    PoissonSigma,
    /// Exact Poisson Cash deviance (`C`-statistic via `PoissonFisher` with Kaastra 2017
    /// low-count goodness-of-fit), or Arnaud PG-stat (`PoissonGaussianBg` via `Trf`) when a
    /// background spectrum is subtracted. Unbiased down to 0-count bins; falls back to
    /// [`Self::PoissonSigma`] only if model evaluation fails.
    PoissonCash,
}

impl RoiWeighting {
    /// Returns the canonical string identifier for this weighting mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unweighted => "Unweighted",
            Self::PoissonSigma => "PoissonSigma",
            Self::PoissonCash => "PoissonCash",
        }
    }
}

impl fmt::Display for RoiWeighting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RoiWeighting {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "Unweighted" | "unweighted" => Ok(Self::Unweighted),
            "PoissonSigma" | "poisson_sigma" | "Poisson" | "poisson" => Ok(Self::PoissonSigma),
            "PoissonCash" | "poisson_cash" | "Cash" | "cash" => Ok(Self::PoissonCash),
            other => Err(format!("unknown RoiWeighting: {other}")),
        }
    }
}

/// Strategy for handling ROI continuum parameters during peak fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ContinuumMode {
    /// Seed continuum from `bkg_est_channels` flanks, then optimize
    /// `Peaks + Continuum` jointly across the full ROI (default).
    #[default]
    Joint,
    /// Fit continuum strictly on `bkg_est_channels` flanks, lock it, and
    /// propagate flank covariance into the peak fit.
    FlankLocked,
}

/// Typed fitted peak parameters and 1σ standard uncertainties.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PeakShape {
    /// Symmetric Gaussian peak `amplitude * exp(-0.5 * ((x - center) / sigma)^2)`.
    Gaussian {
        /// Peak height at `center` (counts or counts/s).
        amplitude: f64,
        /// 1σ uncertainty on `amplitude`.
        amplitude_err: f64,
        /// Peak centroid position `mu` (x-axis units, typically keV or channels).
        center: f64,
        /// 1σ uncertainty on `center`.
        center_err: f64,
        /// Gaussian standard deviation `sigma` (x-axis units).
        sigma: f64,
        /// 1σ uncertainty on `sigma`.
        sigma_err: f64,
    },
    /// Bortel skewed-Gaussian peak with exponential low-energy tail parameter `tau`.
    SkewedGaussian {
        /// Integrated peak area parameter.
        area: f64,
        /// 1σ uncertainty on `area`.
        area_err: f64,
        /// Peak centroid position `mu` (x-axis units).
        center: f64,
        /// 1σ uncertainty on `center`.
        center_err: f64,
        /// Gaussian core standard deviation `sigma` (x-axis units).
        sigma: f64,
        /// 1σ uncertainty on `sigma`.
        sigma_err: f64,
        /// Low-energy exponential tail decay constant `tau` (x-axis units).
        tau: f64,
        /// 1σ uncertainty on `tau`.
        tau_err: f64,
    },
}

impl PeakShape {
    /// Returns the [`FitType`] corresponding to this peak shape variant.
    pub const fn fit_type(self) -> FitType {
        match self {
            Self::Gaussian { .. } => FitType::Gaussian,
            Self::SkewedGaussian { .. } => FitType::SkewedGaussian,
        }
    }

    /// Adds this peak's curve evaluated at `x` into `out` (requires `out.len() == x.len()`).
    pub fn eval_add_into(&self, x: &[f64], out: &mut [f64]) {
        debug_assert_eq!(x.len(), out.len());
        let mut buf = vec![0.0_f64; x.len()];
        match *self {
            Self::Gaussian {
                amplitude,
                center,
                sigma,
                ..
            } => {
                Gaussian::new("g_").eval_into(x, &[amplitude, center, sigma], &mut buf);
            }
            Self::SkewedGaussian {
                area,
                center,
                sigma,
                tau,
                ..
            } => {
                Bortel::new("b_").eval_into(x, &[area, center, sigma, tau], &mut buf);
            }
        }
        for (dst, src) in out.iter_mut().zip(buf.iter()) {
            *dst += *src;
        }
    }

    /// Evaluates this peak's curve at each coordinate in `x`.
    pub fn eval(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0_f64; x.len()];
        self.eval_add_into(x, &mut out);
        out
    }

    /// Converts this peak shape to flat N42 XML `(FitParameters, FitParametersErr)` vectors.
    pub fn to_raw_params(&self) -> (Vec<f64>, Vec<f64>) {
        match *self {
            Self::Gaussian {
                amplitude,
                amplitude_err,
                center,
                center_err,
                sigma,
                sigma_err,
            } => (
                vec![amplitude, center, sigma],
                vec![amplitude_err, center_err, sigma_err],
            ),
            Self::SkewedGaussian {
                area,
                area_err,
                center,
                center_err,
                sigma,
                sigma_err,
                tau,
                tau_err,
            } => (
                vec![area, center, sigma, tau],
                vec![area_err, center_err, sigma_err, tau_err],
            ),
        }
    }

    /// Reconstructs a [`PeakShape`] from flat N42 XML `(FitParameters, FitParametersErr)` slices.
    pub const fn from_raw_params(fit_type: FitType, params: &[f64], errs: &[f64]) -> Option<Self> {
        match fit_type {
            FitType::SkewedGaussian if params.len() >= 4 && errs.len() >= 4 => {
                Some(Self::SkewedGaussian {
                    area: params[0],
                    area_err: errs[0],
                    center: params[1],
                    center_err: errs[1],
                    sigma: params[2],
                    sigma_err: errs[2],
                    tau: params[3],
                    tau_err: errs[3],
                })
            }
            FitType::Gaussian | FitType::SkewedGaussian | FitType::None
                if params.len() >= 3 && errs.len() >= 3 =>
            {
                Some(Self::Gaussian {
                    amplitude: params[0],
                    amplitude_err: errs[0],
                    center: params[1],
                    center_err: errs[1],
                    sigma: params[2],
                    sigma_err: errs[2],
                })
            }
            _ => None,
        }
    }
}

/// Typed fitted ROI continuum model.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum ContinuumShape {
    /// Zero continuum baseline.
    #[default]
    None,
    /// Polynomial continuum in descending degree order `[c_n, ..., c_0]`, matching [`crate::helpers::polyval`].
    Polynomial {
        /// Polynomial coefficients ordered from highest degree to constant term.
        coeffs: Vec<f64>,
    },
    /// Linear baseline `c_1 * x + c_0` plus `ErfcStep` tied to primary `(center, sigma)`.
    Stepped {
        /// Linear slope and intercept `[c_1, c_0]`.
        linear_coeffs: [f64; 2],
        /// Step height of the `ErfcStep` shelf across the peak.
        step: f64,
        /// Center position `mu` of the `ErfcStep` transition.
        center: f64,
        /// Width `sigma` of the `ErfcStep` transition.
        sigma: f64,
    },
}

impl ContinuumShape {
    /// Returns `true` if this continuum is [`ContinuumShape::None`].
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Returns the [`BkgType`] corresponding to this continuum shape.
    pub const fn bkg_type(&self) -> BkgType {
        match self {
            Self::None => BkgType::None,
            Self::Polynomial { coeffs } if coeffs.len() >= 3 => BkgType::Quadratic,
            Self::Polynomial { .. } => BkgType::Linear,
            Self::Stepped { .. } => BkgType::Stepped,
        }
    }

    /// Evaluates the continuum curve at `x` into `out` (requires `out.len() == x.len()`).
    pub fn eval_into(&self, x: &[f64], out: &mut [f64]) {
        debug_assert_eq!(x.len(), out.len());
        match self {
            Self::None => out.fill(0.0),
            Self::Polynomial { coeffs } => {
                for (dst, &xi) in out.iter_mut().zip(x.iter()) {
                    *dst = polyval(coeffs, xi);
                }
            }
            Self::Stepped {
                linear_coeffs,
                step,
                center,
                sigma,
            } => {
                ErfcStep::new("st_").eval_into(x, &[*step, *center, *sigma], out);
                for (dst, &xi) in out.iter_mut().zip(x.iter()) {
                    *dst += polyval(linear_coeffs, xi);
                }
            }
        }
    }

    /// Evaluates the continuum curve at each coordinate in `x`.
    pub fn eval(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0_f64; x.len()];
        self.eval_into(x, &mut out);
        out
    }

    /// Converts this continuum to flat N42 XML `<BackgroundParameters>` coefficients.
    ///
    /// - `Polynomial`: `[c_n, ..., c_0]`
    /// - `Stepped`: `[c_1, c_0, step]`
    pub fn to_raw_params(&self) -> Option<Vec<f64>> {
        match self {
            Self::None => None,
            Self::Polynomial { coeffs } => Some(coeffs.clone()),
            Self::Stepped {
                linear_coeffs,
                step,
                ..
            } => Some(vec![linear_coeffs[0], linear_coeffs[1], *step]),
        }
    }

    /// Reconstructs a [`ContinuumShape`] from N42 XML `<BackgroundParameters>` and [`BkgType`].
    pub fn from_raw_params(
        bkg_type: BkgType,
        raw: Option<&[f64]>,
        primary_center: f64,
        primary_sigma: f64,
    ) -> Self {
        let Some(vals) = raw else {
            return Self::None;
        };
        if vals.is_empty() {
            return Self::None;
        }
        match bkg_type {
            BkgType::None => Self::None,
            BkgType::Stepped if vals.len() >= 2 => Self::Stepped {
                linear_coeffs: [vals[0], vals[1]],
                step: vals.get(2).copied().unwrap_or(0.0),
                center: primary_center,
                sigma: primary_sigma.max(1e-9),
            },
            BkgType::Linear | BkgType::Quadratic | BkgType::Stepped => Self::Polynomial {
                coeffs: vals.to_vec(),
            },
        }
    }
}

/// Goodness-of-fit diagnostics propagated from [`rslmfit::FitReport`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct FitQuality {
    /// Reduced chi-squared (`chi^2 / dof`), if `dof > 0`.
    pub reduced_chisq: Option<f64>,
    /// Goodness-of-fit p-value (Kaastra Cash GOF when available, otherwise chi-squared p-value).
    pub p_value: Option<f64>,
    /// Degrees of freedom (`n_bins - n_free_params`).
    pub dof: usize,
    /// Durbin–Watson residual autocorrelation statistic (approximately 2 for uncorrelated residuals).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durbin_watson: Option<f64>,
    /// Two-sided Wald–Wolfowitz runs-test p-value on residual signs.
    ///
    /// Low values flag systematic structure such as an unresolved doublet or mis-specified continuum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_p_value: Option<f64>,
}

/// Fitted peak parameters, continuum model, fit quality, and net-count accounting for an ROI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    /// Lower bound of the combined multi-peak fitting region (x-axis units).
    pub region_lower: Option<f64>,
    /// Upper bound of the combined multi-peak fitting region (x-axis units).
    pub region_upper: Option<f64>,
    /// Lower bound of this peak's integration/ROI window (x-axis units).
    pub lower: f64,
    /// Upper bound of this peak's integration/ROI window (x-axis units).
    pub upper: f64,

    /// Fitted analytical peak shape parameters and 1σ uncertainties.
    pub peak: PeakShape,
    /// Fitted continuum background model beneath the peak.
    pub continuum: ContinuumShape,
    /// Goodness-of-fit diagnostics for the ROI fit.
    #[serde(default)]
    pub quality: FitQuality,
    /// Number of flank channels per side used to seed or lock the continuum.
    pub bkg_est_channels: i32,

    /// Gross integrated counts (or rate) inside `[lower, upper]`.
    pub g: f64,
    /// Integrated continuum background counts (or rate) inside `[lower, upper]`.
    pub b: f64,
    /// Net peak counts `g - b` inside `[lower, upper]`.
    pub n: f64,
    /// Analytical integrated peak area derived from the fitted [`PeakShape`].
    pub peak_area: f64,
    /// 1σ uncertainty on gross counts `g`.
    pub g_err: f64,
    /// 1σ uncertainty on continuum counts `b`.
    pub b_err: f64,
    /// 1σ uncertainty on net counts `n`.
    pub n_err: f64,
    /// 1σ uncertainty on analytical `peak_area`.
    pub peak_area_err: f64,
}

const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

impl Fit {
    /// Returns the peak amplitude (for [`PeakShape::Gaussian`]) or area (for [`PeakShape::SkewedGaussian`]).
    pub const fn a(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { amplitude, .. } => amplitude,
            PeakShape::SkewedGaussian { area, .. } => area,
        }
    }

    /// Returns the fitted peak centroid `mu` (x-axis units).
    pub const fn mu(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { center, .. } | PeakShape::SkewedGaussian { center, .. } => center,
        }
    }

    /// Returns the fitted Gaussian standard deviation `sigma` (x-axis units).
    pub const fn sigma(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { sigma, .. } | PeakShape::SkewedGaussian { sigma, .. } => sigma,
        }
    }

    /// Returns the Gaussian full width at half maximum (`2 * sqrt(2 * ln 2) * sigma`).
    pub fn fwhm(&self) -> f64 {
        FWHM_PER_SIGMA * self.sigma()
    }

    /// Returns the Bortel low-energy tail parameter `tau` for [`PeakShape::SkewedGaussian`], or `None`.
    pub const fn tau(&self) -> Option<f64> {
        match self.peak {
            PeakShape::Gaussian { .. } => None,
            PeakShape::SkewedGaussian { tau, .. } => Some(tau),
        }
    }

    /// Returns the 1σ uncertainty on [`Self::a`].
    pub const fn a_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { amplitude_err, .. } => amplitude_err,
            PeakShape::SkewedGaussian { area_err, .. } => area_err,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::mu`].
    pub const fn mu_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { center_err, .. }
            | PeakShape::SkewedGaussian { center_err, .. } => center_err,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::sigma`].
    pub const fn sigma_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { sigma_err, .. } | PeakShape::SkewedGaussian { sigma_err, .. } => {
                sigma_err
            }
        }
    }

    /// Returns the 1σ uncertainty on [`Self::fwhm`].
    pub fn fwhm_err(&self) -> f64 {
        FWHM_PER_SIGMA * self.sigma_err()
    }

    /// Returns the 1σ uncertainty on [`Self::tau`], or `None` for symmetric Gaussians.
    pub const fn tau_err(&self) -> Option<f64> {
        match self.peak {
            PeakShape::Gaussian { .. } => None,
            PeakShape::SkewedGaussian { tau_err, .. } => Some(tau_err),
        }
    }

    /// Evaluates the fitted peak component at each coordinate in `x`.
    pub fn eval_peak(&self, x: &[f64]) -> Vec<f64> {
        self.peak.eval(x)
    }

    /// Evaluates the fitted continuum component at each coordinate in `x`.
    pub fn eval_continuum(&self, x: &[f64]) -> Vec<f64> {
        self.continuum.eval(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_accessors_raw_roundtrip_and_serde() {
        let fit = Fit {
            region_lower: Some(600.0),
            region_upper: Some(720.0),
            lower: 640.0,
            upper: 680.0,
            peak: PeakShape::Gaussian {
                amplitude: 100.0,
                amplitude_err: 5.0,
                center: 661.7,
                center_err: 0.2,
                sigma: 2.0,
                sigma_err: 0.1,
            },
            continuum: ContinuumShape::Stepped {
                linear_coeffs: [-0.02, 20.0],
                step: 15.0,
                center: 661.7,
                sigma: 2.0,
            },
            quality: FitQuality {
                reduced_chisq: Some(1.05),
                p_value: Some(0.42),
                dof: 24,
                ..FitQuality::default()
            },
            bkg_est_channels: 3,
            g: 500.0,
            b: 100.0,
            n: 400.0,
            peak_area: 400.0,
            g_err: 22.0,
            b_err: 10.0,
            n_err: 24.0,
            peak_area_err: 24.0,
        };

        assert!((fit.a() - 100.0).abs() < 1e-12);
        assert!((fit.mu() - 661.7).abs() < 1e-12);
        assert!((fit.sigma() - 2.0).abs() < 1e-12);
        assert!(2.0f64.mul_add(-FWHM_PER_SIGMA, fit.fwhm()).abs() < 1e-12);
        assert_eq!(fit.tau(), None);

        let (raw_p, raw_e) = fit.peak.to_raw_params();
        assert_eq!(
            PeakShape::from_raw_params(FitType::Gaussian, &raw_p, &raw_e),
            Some(fit.peak)
        );
        let raw_b = fit.continuum.to_raw_params();
        assert_eq!(
            ContinuumShape::from_raw_params(
                BkgType::Stepped,
                raw_b.as_deref(),
                fit.mu(),
                fit.sigma()
            ),
            fit.continuum
        );

        let c_lo = fit.eval_continuum(&[640.0])[0];
        let c_hi = fit.eval_continuum(&[685.0])[0];
        assert!(
            c_lo > c_hi + 10.0,
            "stepped continuum must drop across peak"
        );

        assert_eq!(
            RoiWeighting::from_str("PoissonCash").unwrap(),
            RoiWeighting::PoissonCash
        );
        let json = serde_json::to_string(&fit).unwrap();
        let back: Fit = serde_json::from_str(&json).unwrap();
        assert_eq!(back, fit);

        // Cover FitType / BkgType / RoiWeighting Display & FromStr arms.
        assert_eq!(FitType::from_str("None").unwrap(), FitType::None);
        assert_eq!(FitType::from_str("Gaussian").unwrap(), FitType::Gaussian);
        assert_eq!(FitType::from_str("SkewedGaussian").unwrap(), FitType::SkewedGaussian);
        assert_eq!(FitType::from_str("Bortel").unwrap(), FitType::SkewedGaussian);
        assert!(FitType::from_str("Nope").is_err());

        assert_eq!(BkgType::from_str("None").unwrap(), BkgType::None);
        assert_eq!(BkgType::from_str("Linear").unwrap(), BkgType::Linear);
        assert_eq!(BkgType::from_str("Quadratic").unwrap(), BkgType::Quadratic);
        assert_eq!(BkgType::from_str("Stepped").unwrap(), BkgType::Stepped);
        assert_eq!(BkgType::from_str("ErfcStep").unwrap(), BkgType::Stepped);
        assert!(BkgType::from_str("Nope").is_err());

        for (w, s) in [
            (RoiWeighting::Unweighted, "Unweighted"),
            (RoiWeighting::PoissonSigma, "PoissonSigma"),
            (RoiWeighting::PoissonCash, "PoissonCash"),
        ] {
            assert_eq!(w.to_string(), s);
            assert_eq!(RoiWeighting::from_str(s).unwrap(), w);
        }
        assert!(RoiWeighting::from_str("bogus").is_err());

        // Cover SkewedGaussian PeakShape, ContinuumShape variants, and Fit error accessors.
        let skewed = PeakShape::SkewedGaussian {
            area: 500.0,
            area_err: 20.0,
            center: 661.7,
            center_err: 0.15,
            sigma: 1.5,
            sigma_err: 0.05,
            tau: 0.8,
            tau_err: 0.1,
        };
        assert_eq!(fit.peak.fit_type(), FitType::Gaussian);
        assert_eq!(skewed.fit_type(), FitType::SkewedGaussian);
        let (sp, se) = skewed.to_raw_params();
        assert_eq!(
            PeakShape::from_raw_params(FitType::SkewedGaussian, &sp, &se),
            Some(skewed)
        );
        assert_eq!(PeakShape::from_raw_params(FitType::Gaussian, &[1.0], &[0.1]), None);
        assert!(!skewed.eval(&[660.0, 661.7, 663.0]).is_empty());

        let mut skewed_fit = fit.clone();
        skewed_fit.peak = skewed;
        assert_eq!(skewed_fit.a(), 500.0);
        assert_eq!(skewed_fit.a_err(), 20.0);
        assert_eq!(skewed_fit.mu_err(), 0.15);
        assert_eq!(skewed_fit.sigma_err(), 0.05);
        assert!(FWHM_PER_SIGMA.mul_add(-0.05, skewed_fit.fwhm_err()).abs() < 1e-12);
        assert_eq!(skewed_fit.tau(), Some(0.8));
        assert_eq!(skewed_fit.tau_err(), Some(0.1));
        assert_eq!(fit.tau_err(), None);
        assert_eq!(fit.a_err(), 5.0);
        assert_eq!(fit.mu_err(), 0.2);
        assert_eq!(fit.sigma_err(), 0.1);
        assert!(!fit.eval_peak(&[661.7]).is_empty());

        assert!(ContinuumShape::None.is_none());
        assert_eq!(ContinuumShape::None.bkg_type(), BkgType::None);
        assert_eq!(ContinuumShape::None.to_raw_params(), None);
        assert_eq!(ContinuumShape::None.eval(&[1.0, 2.0]), vec![0.0, 0.0]);
        assert_eq!(
            ContinuumShape::from_raw_params(BkgType::Linear, None, 0.0, 1.0),
            ContinuumShape::None
        );
        assert_eq!(
            ContinuumShape::from_raw_params(BkgType::Linear, Some(&[]), 0.0, 1.0),
            ContinuumShape::None
        );
        assert_eq!(
            ContinuumShape::from_raw_params(BkgType::None, Some(&[1.0, 2.0]), 0.0, 1.0),
            ContinuumShape::None
        );
        let lin = ContinuumShape::from_raw_params(BkgType::Linear, Some(&[2.0, 5.0]), 0.0, 1.0);
        assert_eq!(lin.bkg_type(), BkgType::Linear);
        assert_eq!(lin.to_raw_params(), Some(vec![2.0, 5.0]));
        assert_eq!(lin.eval(&[0.0, 3.0]), vec![5.0, 11.0]);
        let quad = ContinuumShape::Polynomial {
            coeffs: vec![1.0, 2.0, 3.0],
        };
        assert_eq!(quad.bkg_type(), BkgType::Quadratic);
        assert_eq!(fit.continuum.bkg_type(), BkgType::Stepped);
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_gaussian_peak_shape_raw_round_trip(
                amp in 1.0_f64..1e6_f64,
                amp_err in 0.0_f64..1e3_f64,
                center in 0.0_f64..1e4_f64,
                center_err in 0.0_f64..10.0_f64,
                sigma in 0.01_f64..100.0_f64,
                sigma_err in 0.0_f64..10.0_f64,
            ) {
                let p = PeakShape::Gaussian {
                    amplitude: amp,
                    amplitude_err: amp_err,
                    center,
                    center_err,
                    sigma,
                    sigma_err,
                };
                let (raw_p, raw_e) = p.to_raw_params();
                prop_assert_eq!(
                    PeakShape::from_raw_params(FitType::Gaussian, &raw_p, &raw_e),
                    Some(p)
                );
                // Gaussian evaluated at its center must equal amplitude.
                let at_center = p.eval(&[center])[0];
                prop_assert!((at_center - amp).abs() <= 1e-9 * amp.max(1.0));
            }
        }
    }
}
