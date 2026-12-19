//! Data structures representing fitted ROI peaks, continuum models, and goodness-of-fit diagnostics.

use std::fmt;
use std::str::FromStr;

use rslmfit::Component;
use rslmfit::models::{Bortel, CrystalBall, ErfcStep, Gaussian, Hypermet, Voigt};
use serde::{Deserialize, Serialize};

use crate::helpers::polyval;

const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

/// Continuum background functional form used in ROI peak fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BkgType {
    /// No continuum component (peaks fitted directly to net counts).
    None,
    /// Linear continuum `c_1 * x + c_0`.
    Linear,
    /// Quadratic continuum `c_2 * x^2 + c_1 * x + c_0`.
    Quadratic,
    /// Linear continuum plus a complementary error-function step (`ErfcStep`) tied to the primary peak.
    Stepped,
}

/// Strategy for handling ROI continuum parameters during peak fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ContinuumMode {
    /// Seeds continuum from `bkg_est_channels` flanks, then optimizes
    /// `Peaks + Continuum` jointly across the full ROI (default).
    #[default]
    Joint,
    /// Fits continuum strictly on `bkg_est_channels` flanks, locks it, and
    /// propagates flank covariance into the peak fit.
    FlankLocked,
}

/// Typed fitted ROI continuum model.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum ContinuumShape {
    /// No continuum component.
    #[default]
    None,
    /// Polynomial continuum in descending degree order (`[c_n, …, c_0]`).
    Polynomial {
        /// Descending polynomial coefficients matching [`crate::helpers::polyval`].
        coeffs: Vec<f64>,
    },
    /// Linear baseline `c_1 * x + c_0` plus an `ErfcStep` tied to primary `(center, sigma)`.
    Stepped {
        /// Linear baseline coefficients `[slope, intercept]`.
        linear_coeffs: [f64; 2],
        /// Step height across the peak (counts).
        step: f64,
        /// Step midpoint energy or channel (tied to the primary peak center).
        center: f64,
        /// Step transition width (tied to the primary peak `sigma`).
        sigma: f64,
    },
}

/// Fitted peak parameters, continuum model, fit quality, and net-count accounting for an ROI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    /// Lower bound of the enclosing multi-peak fit region (energy or channel), if applicable.
    pub region_lower: Option<f64>,
    /// Upper bound of the enclosing multi-peak fit region (energy or channel), if applicable.
    pub region_upper: Option<f64>,
    /// Lower bound of this individual peak's integration window.
    pub lower: f64,
    /// Upper bound of this individual peak's integration window.
    pub upper: f64,

    /// Fitted peak profile and 1σ parameter uncertainties.
    pub peak: PeakShape,
    /// Fitted continuum background model for the enclosing ROI.
    pub continuum: ContinuumShape,
    /// Goodness-of-fit diagnostics for the ROI fit.
    #[serde(default)]
    pub quality: FitQuality,
    /// Number of flank channels per side used to seed or lock the continuum.
    pub bkg_est_channels: i32,

    /// Gross raw counts summed over `[lower, upper]`.
    pub g: f64,
    /// Continuum background counts summed over `[lower, upper]`.
    pub b: f64,
    /// Net peak counts (`g - b`) summed over `[lower, upper]`.
    pub n: f64,
    /// Analytic peak area summed over the fitted ROI grid.
    pub peak_area: f64,
    /// 1σ statistical uncertainty on [`Self::g`].
    pub g_err: f64,
    /// 1σ propagated uncertainty on [`Self::b`].
    pub b_err: f64,
    /// 1σ combined statistical and background uncertainty on [`Self::n`].
    pub n_err: f64,
    /// 1σ propagated uncertainty on [`Self::peak_area`] from the peak covariance matrix.
    pub peak_area_err: f64,
}

/// Goodness-of-fit diagnostics propagated from [`rslmfit::FitReport`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct FitQuality {
    /// Reduced chi-squared (`chi² / dof`), if `dof > 0`.
    pub reduced_chisq: Option<f64>,
    /// Upper-tail goodness-of-fit p-value (Kaastra Cash GOF when available, else chi-squared).
    pub p_value: Option<f64>,
    /// Degrees of freedom (`n_bins - n_free_params`).
    pub dof: usize,
    /// Durbin–Watson residual autocorrelation statistic (approximately `2.0` for uncorrelated residuals).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durbin_watson: Option<f64>,
    /// Two-sided Wald–Wolfowitz runs-test p-value on residual signs.
    ///
    /// Low values flag systematic structure such as an unresolved doublet or mis-specified continuum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_p_value: Option<f64>,
    /// Number of outer solver iterations performed by `rslmfit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<usize>,
    /// Exact derived full width at half maximum from `rslmfit` (accounts for tail/Lorentzian broadening).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_fwhm: Option<f64>,
    /// Delta-method 1σ uncertainty on [`Self::derived_fwhm`] using the full peak covariance matrix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_fwhm_err: Option<f64>,
    /// Exact peak apex (mode) from `rslmfit` (equals `center` for symmetric peaks; shifted for Bortel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_mode: Option<f64>,
    /// Delta-method 1σ uncertainty on [`Self::derived_mode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_mode_err: Option<f64>,
}

/// Peak profile family used by [`super::gaussian_fitter::fit_roi_peaks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitType {
    /// No peak fit selected.
    None,
    /// Symmetric Gaussian peak (`[amplitude, center, sigma]`).
    Gaussian,
    /// Bortel skewed Gaussian peak with low-energy exponential tail (`[area, center, sigma, tau]`).
    SkewedGaussian,
    /// Voigt profile (convolution of Gaussian and Lorentzian: `[amplitude, center, sigma, gamma]`).
    Voigt,
    /// Crystal Ball profile (Gaussian core + smooth C¹ power-law left tail: `[amplitude, center, sigma, alpha, n]`).
    CrystalBall,
    /// Phillips–Marlow `HPGe` `HYPERMET` photopeak (Gaussian core + incomplete-charge EMG tail + Compton `erfc` step:
    /// `[area, center, sigma, tail_fraction, tau, step_amplitude]`).
    Hypermet,
}

/// Typed fitted peak parameters and 1σ uncertainties.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PeakShape {
    /// Symmetric Gaussian profile.
    Gaussian {
        /// Peak height at `center` (counts).
        amplitude: f64,
        /// 1σ uncertainty on [`amplitude`](Self::Gaussian::amplitude).
        amplitude_err: f64,
        /// Peak centroid (`keV` or channel).
        center: f64,
        /// 1σ uncertainty on [`center`](Self::Gaussian::center).
        center_err: f64,
        /// Gaussian standard deviation (`keV` or channel).
        sigma: f64,
        /// 1σ uncertainty on [`sigma`](Self::Gaussian::sigma).
        sigma_err: f64,
    },
    /// Bortel skewed Gaussian profile with a low-energy exponential tail.
    SkewedGaussian {
        /// Integrated peak area parameter (counts × axis unit).
        area: f64,
        /// 1σ uncertainty on [`area`](Self::SkewedGaussian::area).
        area_err: f64,
        /// Peak centroid (`keV` or channel).
        center: f64,
        /// 1σ uncertainty on [`center`](Self::SkewedGaussian::center).
        center_err: f64,
        /// Gaussian core standard deviation (`keV` or channel).
        sigma: f64,
        /// 1σ uncertainty on [`sigma`](Self::SkewedGaussian::sigma).
        sigma_err: f64,
        /// Exponential low-energy tail decay length (`keV` or channel).
        tau: f64,
        /// 1σ uncertainty on [`tau`](Self::SkewedGaussian::tau).
        tau_err: f64,
    },
    /// Voigt profile (exact Faddeeva convolution of Gaussian `sigma` and Lorentzian `gamma`).
    Voigt {
        /// Integrated area / amplitude scale parameter.
        amplitude: f64,
        /// 1σ uncertainty on [`amplitude`](Self::Voigt::amplitude).
        amplitude_err: f64,
        /// Peak center (`keV` or channel).
        center: f64,
        /// 1σ uncertainty on [`center`](Self::Voigt::center).
        center_err: f64,
        /// Gaussian standard deviation (`keV` or channel).
        sigma: f64,
        /// 1σ uncertainty on [`sigma`](Self::Voigt::sigma).
        sigma_err: f64,
        /// Lorentzian half-width at half-maximum (`keV` or channel).
        gamma: f64,
        /// 1σ uncertainty on [`gamma`](Self::Voigt::gamma).
        gamma_err: f64,
    },
    /// Crystal Ball profile (Gaussian core with smooth C¹ power-law low-energy tail).
    CrystalBall {
        /// Peak amplitude at `center` (counts).
        amplitude: f64,
        /// 1σ uncertainty on [`amplitude`](Self::CrystalBall::amplitude).
        amplitude_err: f64,
        /// Gaussian core center (`keV` or channel).
        center: f64,
        /// 1σ uncertainty on [`center`](Self::CrystalBall::center).
        center_err: f64,
        /// Gaussian core standard deviation (`keV` or channel).
        sigma: f64,
        /// 1σ uncertainty on [`sigma`](Self::CrystalBall::sigma).
        sigma_err: f64,
        /// Left-tail transition threshold `alpha > 0` (in units of `sigma`).
        alpha: f64,
        /// 1σ uncertainty on [`alpha`](Self::CrystalBall::alpha).
        alpha_err: f64,
        /// Power-law tail exponent `n > 1`.
        n: f64,
        /// 1σ uncertainty on [`n`](Self::CrystalBall::n).
        n_err: f64,
    },
    /// Phillips–Marlow (1976) `HYPERMET` semiconductor photopeak profile.
    Hypermet {
        /// Net photopeak area (Gaussian core + incomplete-charge tail, excluding Compton step).
        area: f64,
        /// 1σ uncertainty on [`area`](Self::Hypermet::area).
        area_err: f64,
        /// Gaussian photopeak center (`keV` or channel).
        center: f64,
        /// 1σ uncertainty on [`center`](Self::Hypermet::center).
        center_err: f64,
        /// Gaussian core standard deviation (`keV` or channel).
        sigma: f64,
        /// 1σ uncertainty on [`sigma`](Self::Hypermet::sigma).
        sigma_err: f64,
        /// Incomplete-charge-collection tail fraction `f_tail` in `[0, 1]`.
        tail_fraction: f64,
        /// 1σ uncertainty on [`tail_fraction`](Self::Hypermet::tail_fraction).
        tail_fraction_err: f64,
        /// Exponential low-energy tail decay length (`keV` or channel).
        tau: f64,
        /// 1σ uncertainty on [`tau`](Self::Hypermet::tau).
        tau_err: f64,
        /// Low-energy Compton / escape continuum step height (counts).
        step_amplitude: f64,
        /// 1σ uncertainty on [`step_amplitude`](Self::Hypermet::step_amplitude).
        step_amplitude_err: f64,
    },
}

/// Statistical weighting and objective mode for ROI peak fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RoiWeighting {
    /// Ordinary unweighted least squares.
    #[default]
    Unweighted,
    /// Inverse-variance chi-squared weighting (`sigma_i = sqrt(y_i)` or foreground+background propagated `sigma_i`).
    PoissonSigma,
    /// Exact Poisson Cash deviance (`C`-statistic via `PoissonFisher` with Bonamente–Kaastra GOF),
    /// or Wachter–Cash joint Poisson source+background profile likelihood (`W`-statistic via
    /// `Objective::PoissonWStat` and `PoissonFisher`) when a background spectrum is supplied.
    ///
    /// Unbiased down to 0-count source and background bins; falls back to [`Self::PoissonSigma`]
    /// only if model evaluation fails.
    PoissonCash,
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

impl ContinuumShape {
    /// Returns the corresponding [`BkgType`] variant for this continuum shape.
    pub const fn bkg_type(&self) -> BkgType {
        match self {
            Self::None => BkgType::None,
            Self::Polynomial { coeffs } if coeffs.len() >= 3 => BkgType::Quadratic,
            Self::Polynomial { .. } => BkgType::Linear,
            Self::Stepped { .. } => BkgType::Stepped,
        }
    }

    /// Evaluates the continuum curve at each coordinate in `x`.
    pub fn eval(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0_f64; x.len()];
        self.eval_into(x, &mut out);
        out
    }

    /// Evaluates the continuum curve at `x` into `out`.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if `x.len() != out.len()`.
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

    /// Returns `true` if this continuum is [`Self::None`].
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Converts this continuum into flat N42 XML `<BackgroundParameters>` coefficients.
    ///
    /// Returns `[c_n, …, c_0]` for [`Self::Polynomial`] and `[c_1, c_0, step]` for
    /// [`Self::Stepped`].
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
}

impl Fit {
    /// Returns the peak amplitude (`Gaussian`/`Voigt`/`CrystalBall`) or net area (`SkewedGaussian`/`Hypermet`).
    pub const fn a(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { amplitude, .. }
            | PeakShape::Voigt { amplitude, .. }
            | PeakShape::CrystalBall { amplitude, .. } => amplitude,
            PeakShape::SkewedGaussian { area, .. } | PeakShape::Hypermet { area, .. } => area,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::a`].
    pub const fn a_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { amplitude_err, .. }
            | PeakShape::Voigt { amplitude_err, .. }
            | PeakShape::CrystalBall { amplitude_err, .. } => amplitude_err,
            PeakShape::SkewedGaussian { area_err, .. } | PeakShape::Hypermet { area_err, .. } => {
                area_err
            }
        }
    }

    /// Evaluates the fitted continuum model at each coordinate in `x`.
    pub fn eval_continuum(&self, x: &[f64]) -> Vec<f64> {
        self.continuum.eval(x)
    }

    /// Evaluates the fitted peak profile at each coordinate in `x`.
    pub fn eval_peak(&self, x: &[f64]) -> Vec<f64> {
        self.peak.eval(x)
    }

    /// Returns the peak FWHM (exact derived Bortel/Voigt/CrystalBall FWHM when available,
    /// falling back to `2 * sqrt(2 * ln 2) * sigma` for Gaussian peaks).
    pub fn fwhm(&self) -> f64 {
        self.quality
            .derived_fwhm
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| self.peak.fwhm())
    }

    /// Returns the 1σ uncertainty on [`Self::fwhm`] (exact delta-method SE when fitted).
    pub fn fwhm_err(&self) -> f64 {
        self.quality
            .derived_fwhm_err
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or_else(|| self.peak.fwhm_err())
    }

    /// Returns the exact peak apex (mode): equals [`Self::mu`] for symmetric peaks and the
    /// shifted Bortel mode for [`PeakShape::SkewedGaussian`].
    pub fn mode(&self) -> f64 {
        self.quality
            .derived_mode
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.peak.mode())
    }

    /// Returns the 1σ uncertainty on [`Self::mode`].
    pub fn mode_err(&self) -> f64 {
        self.quality
            .derived_mode_err
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or_else(|| self.mu_err())
    }

    /// Returns the peak centroid `mu`.
    pub const fn mu(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { center, .. }
            | PeakShape::SkewedGaussian { center, .. }
            | PeakShape::Voigt { center, .. }
            | PeakShape::CrystalBall { center, .. }
            | PeakShape::Hypermet { center, .. } => center,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::mu`].
    pub const fn mu_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { center_err, .. }
            | PeakShape::SkewedGaussian { center_err, .. }
            | PeakShape::Voigt { center_err, .. }
            | PeakShape::CrystalBall { center_err, .. }
            | PeakShape::Hypermet { center_err, .. } => center_err,
        }
    }

    /// Returns the Gaussian core standard deviation `sigma`.
    pub const fn sigma(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { sigma, .. }
            | PeakShape::SkewedGaussian { sigma, .. }
            | PeakShape::Voigt { sigma, .. }
            | PeakShape::CrystalBall { sigma, .. }
            | PeakShape::Hypermet { sigma, .. } => sigma,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::sigma`].
    pub const fn sigma_err(&self) -> f64 {
        match self.peak {
            PeakShape::Gaussian { sigma_err, .. }
            | PeakShape::SkewedGaussian { sigma_err, .. }
            | PeakShape::Voigt { sigma_err, .. }
            | PeakShape::CrystalBall { sigma_err, .. }
            | PeakShape::Hypermet { sigma_err, .. } => sigma_err,
        }
    }

    /// Returns the low-energy exponential tail parameter `tau`, if this peak has an EMG tail.
    pub const fn tau(&self) -> Option<f64> {
        match self.peak {
            PeakShape::SkewedGaussian { tau, .. } | PeakShape::Hypermet { tau, .. } => Some(tau),
            PeakShape::Gaussian { .. }
            | PeakShape::Voigt { .. }
            | PeakShape::CrystalBall { .. } => None,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::tau`], if this peak has an EMG tail.
    pub const fn tau_err(&self) -> Option<f64> {
        match self.peak {
            PeakShape::SkewedGaussian { tau_err, .. } | PeakShape::Hypermet { tau_err, .. } => {
                Some(tau_err)
            }
            PeakShape::Gaussian { .. }
            | PeakShape::Voigt { .. }
            | PeakShape::CrystalBall { .. } => None,
        }
    }

    /// Returns the Lorentzian half-width `gamma`, if this peak is a [`PeakShape::Voigt`].
    pub const fn gamma(&self) -> Option<f64> {
        match self.peak {
            PeakShape::Voigt { gamma, .. } => Some(gamma),
            PeakShape::Gaussian { .. }
            | PeakShape::SkewedGaussian { .. }
            | PeakShape::CrystalBall { .. }
            | PeakShape::Hypermet { .. } => None,
        }
    }

    /// Returns the 1σ uncertainty on [`Self::gamma`], if this peak is a [`PeakShape::Voigt`].
    pub const fn gamma_err(&self) -> Option<f64> {
        match self.peak {
            PeakShape::Voigt { gamma_err, .. } => Some(gamma_err),
            PeakShape::Gaussian { .. }
            | PeakShape::SkewedGaussian { .. }
            | PeakShape::CrystalBall { .. }
            | PeakShape::Hypermet { .. } => None,
        }
    }
}

impl FromStr for FitType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "None" => Ok(Self::None),
            "Gaussian" => Ok(Self::Gaussian),
            "SkewedGaussian" | "Bortel" => Ok(Self::SkewedGaussian),
            "Voigt" => Ok(Self::Voigt),
            "CrystalBall" | "Crystal_Ball" => Ok(Self::CrystalBall),
            "Hypermet" | "HYPERMET" => Ok(Self::Hypermet),
            _ => Err(format!("unknown FitType: {s}")),
        }
    }
}

impl PeakShape {
    /// Evaluates this peak profile at each coordinate in `x`.
    pub fn eval(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0_f64; x.len()];
        self.eval_add_into(x, &mut out);
        out
    }

    /// Adds this peak profile evaluated at `x` into `out`.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if `x.len() != out.len()`.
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
            Self::Voigt {
                amplitude,
                center,
                sigma,
                gamma,
                ..
            } => {
                Voigt::new("v_").eval_into(x, &[amplitude, center, sigma, gamma], &mut buf);
            }
            Self::CrystalBall {
                amplitude,
                center,
                sigma,
                alpha,
                n,
                ..
            } => {
                CrystalBall::new("cb_").eval_into(x, &[amplitude, center, sigma, alpha, n], &mut buf);
            }
            Self::Hypermet {
                area,
                center,
                sigma,
                tail_fraction,
                tau,
                step_amplitude,
                ..
            } => {
                Hypermet::new("hm_").eval_into(
                    x,
                    &[area, center, sigma, tail_fraction, tau, step_amplitude],
                    &mut buf,
                );
            }
        }
        for (dst, src) in out.iter_mut().zip(buf.iter()) {
            *dst += *src;
        }
    }

    /// Computes the exact full width at half maximum (FWHM) for this peak profile.
    pub fn fwhm(&self) -> f64 {
        match *self {
            Self::Gaussian { sigma, .. } => FWHM_PER_SIGMA * sigma,
            Self::SkewedGaussian {
                area,
                center,
                sigma,
                tau,
                ..
            } => {
                let comp = Bortel::new("b_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma, |d| (d.eval)(&[area, center, sigma, tau]))
            }
            Self::Voigt {
                amplitude,
                center,
                sigma,
                gamma,
                ..
            } => {
                let comp = Voigt::new("v_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma, |d| {
                        (d.eval)(&[amplitude, center, sigma, gamma])
                    })
            }
            Self::CrystalBall {
                amplitude,
                center,
                sigma,
                alpha,
                n,
                ..
            } => {
                let comp = CrystalBall::new("cb_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma, |d| {
                        (d.eval)(&[amplitude, center, sigma, alpha, n])
                    })
            }
            Self::Hypermet {
                area,
                center,
                sigma,
                tail_fraction,
                tau,
                step_amplitude,
                ..
            } => {
                let comp = Hypermet::new("hm_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma, |d| {
                        (d.eval)(&[area, center, sigma, tail_fraction, tau, step_amplitude])
                    })
            }
        }
    }

    /// Computes a first-order 1σ uncertainty estimate on [`Self::fwhm`] from marginal parameter
    /// errors (used when full covariance delta-method `FitQuality::derived_fwhm_err` is absent).
    pub fn fwhm_err(&self) -> f64 {
        match *self {
            Self::Gaussian { sigma_err, .. } => FWHM_PER_SIGMA * sigma_err,
            Self::CrystalBall {
                amplitude,
                center,
                sigma,
                sigma_err,
                alpha,
                alpha_err,
                n,
                n_err,
                ..
            } => {
                let comp = CrystalBall::new("cb_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma_err, |d| {
                        let mut g = [0.0; 5];
                        (d.grad)(&[amplitude, center, sigma, alpha, n], &mut g);
                        (g[2] * sigma_err)
                            .hypot(g[3] * alpha_err)
                            .hypot(g[4] * n_err)
                    })
            }
            Self::Hypermet {
                area,
                center,
                sigma,
                sigma_err,
                tail_fraction,
                tail_fraction_err,
                tau,
                tau_err,
                step_amplitude,
                ..
            } => {
                let comp = Hypermet::new("hm_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma_err, |d| {
                        let mut g = [0.0; 6];
                        (d.grad)(
                            &[area, center, sigma, tail_fraction, tau, step_amplitude],
                            &mut g,
                        );
                        (g[2] * sigma_err)
                            .hypot(g[3] * tail_fraction_err)
                            .hypot(g[4] * tau_err)
                    })
            }
            Self::SkewedGaussian {
                area,
                center,
                sigma,
                sigma_err,
                tau,
                tau_err,
                ..
            } => {
                let comp = Bortel::new("b_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma_err, |d| {
                        let mut g = [0.0; 4];
                        (d.grad)(&[area, center, sigma, tau], &mut g);
                        (g[2] * sigma_err).hypot(g[3] * tau_err)
                    })
            }
            Self::Voigt {
                amplitude,
                center,
                sigma,
                sigma_err,
                gamma,
                gamma_err,
                ..
            } => {
                let comp = Voigt::new("v_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "fwhm")
                    .map_or(FWHM_PER_SIGMA * sigma_err, |d| {
                        let mut g = [0.0; 4];
                        (d.grad)(&[amplitude, center, sigma, gamma], &mut g);
                        (g[2] * sigma_err).hypot(g[3] * gamma_err)
                    })
            }
        }
    }

    /// Computes the exact peak apex (mode) coordinate.
    pub fn mode(&self) -> f64 {
        match *self {
            Self::Gaussian { center, .. }
            | Self::Voigt { center, .. }
            | Self::CrystalBall { center, .. }
            | Self::Hypermet { center, .. } => center,
            Self::SkewedGaussian {
                area,
                center,
                sigma,
                tau,
                ..
            } => {
                let comp = Bortel::new("b_");
                comp.derived_specs()
                    .iter()
                    .find(|d| d.name == "mode")
                    .map_or(center, |d| (d.eval)(&[area, center, sigma, tau]))
            }
        }
    }

    /// Returns the [`FitType`] variant corresponding to this peak shape.
    pub const fn fit_type(self) -> FitType {
        match self {
            Self::Gaussian { .. } => FitType::Gaussian,
            Self::SkewedGaussian { .. } => FitType::SkewedGaussian,
            Self::Voigt { .. } => FitType::Voigt,
            Self::CrystalBall { .. } => FitType::CrystalBall,
            Self::Hypermet { .. } => FitType::Hypermet,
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
            FitType::Voigt if params.len() >= 4 && errs.len() >= 4 => Some(Self::Voigt {
                amplitude: params[0],
                amplitude_err: errs[0],
                center: params[1],
                center_err: errs[1],
                sigma: params[2],
                sigma_err: errs[2],
                gamma: params[3],
                gamma_err: errs[3],
            }),
            FitType::CrystalBall if params.len() >= 5 && errs.len() >= 5 => {
                Some(Self::CrystalBall {
                    amplitude: params[0],
                    amplitude_err: errs[0],
                    center: params[1],
                    center_err: errs[1],
                    sigma: params[2],
                    sigma_err: errs[2],
                    alpha: params[3],
                    alpha_err: errs[3],
                    n: params[4],
                    n_err: errs[4],
                })
            }
            FitType::Hypermet if params.len() >= 6 && errs.len() >= 6 => Some(Self::Hypermet {
                area: params[0],
                area_err: errs[0],
                center: params[1],
                center_err: errs[1],
                sigma: params[2],
                sigma_err: errs[2],
                tail_fraction: params[3],
                tail_fraction_err: errs[3],
                tau: params[4],
                tau_err: errs[4],
                step_amplitude: params[5],
                step_amplitude_err: errs[5],
            }),
            FitType::Gaussian
            | FitType::SkewedGaussian
            | FitType::Voigt
            | FitType::CrystalBall
            | FitType::Hypermet
            | FitType::None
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

    /// Converts this peak shape into flat N42 XML `(FitParameters, FitParametersErr)` vectors.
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
            Self::Voigt {
                amplitude,
                amplitude_err,
                center,
                center_err,
                sigma,
                sigma_err,
                gamma,
                gamma_err,
            } => (
                vec![amplitude, center, sigma, gamma],
                vec![amplitude_err, center_err, sigma_err, gamma_err],
            ),
            Self::CrystalBall {
                amplitude,
                amplitude_err,
                center,
                center_err,
                sigma,
                sigma_err,
                alpha,
                alpha_err,
                n,
                n_err,
            } => (
                vec![amplitude, center, sigma, alpha, n],
                vec![amplitude_err, center_err, sigma_err, alpha_err, n_err],
            ),
            Self::Hypermet {
                area,
                area_err,
                center,
                center_err,
                sigma,
                sigma_err,
                tail_fraction,
                tail_fraction_err,
                tau,
                tau_err,
                step_amplitude,
                step_amplitude_err,
            } => (
                vec![area, center, sigma, tail_fraction, tau, step_amplitude],
                vec![
                    area_err,
                    center_err,
                    sigma_err,
                    tail_fraction_err,
                    tau_err,
                    step_amplitude_err,
                ],
            ),
        }
    }
}

impl RoiWeighting {
    /// Returns the canonical string name of this weighting mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unweighted => "Unweighted",
            Self::PoissonSigma => "PoissonSigma",
            Self::PoissonCash => "PoissonCash",
        }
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

impl fmt::Display for RoiWeighting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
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
        assert_eq!(FitType::from_str("Hypermet").unwrap(), FitType::Hypermet);
        assert_eq!(FitType::from_str("HYPERMET").unwrap(), FitType::Hypermet);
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
        assert!(skewed_fit.fwhm() > FWHM_PER_SIGMA * skewed_fit.sigma());
        assert!(skewed_fit.fwhm_err().is_finite() && skewed_fit.fwhm_err() > 0.0);
        assert!(skewed_fit.mode() < skewed_fit.mu());
        assert_eq!(skewed_fit.tau(), Some(0.8));
        assert_eq!(skewed_fit.tau_err(), Some(0.1));
        assert_eq!(fit.tau_err(), None);
        assert_eq!(fit.a_err(), 5.0);
        assert_eq!(fit.mu_err(), 0.2);
        assert_eq!(fit.sigma_err(), 0.1);
        assert!(!fit.eval_peak(&[661.7]).is_empty());

        let hypermet = PeakShape::Hypermet {
            area: 1200.0,
            area_err: 35.0,
            center: 661.7,
            center_err: 0.08,
            sigma: 1.4,
            sigma_err: 0.03,
            tail_fraction: 0.16,
            tail_fraction_err: 0.02,
            tau: 2.2,
            tau_err: 0.15,
            step_amplitude: 9.0,
            step_amplitude_err: 1.1,
        };
        assert_eq!(hypermet.fit_type(), FitType::Hypermet);
        let (hp, he) = hypermet.to_raw_params();
        assert_eq!(
            PeakShape::from_raw_params(FitType::Hypermet, &hp, &he),
            Some(hypermet)
        );
        assert!(hypermet.fwhm() >= FWHM_PER_SIGMA * 1.4);
        assert!(hypermet.fwhm_err() > 0.0);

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
