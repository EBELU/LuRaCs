use std::str::FromStr;

use ndarray::Array1;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitType {
    None,
    Gaussian,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BkgType {
    None,
    Linear,
    Quadratic,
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

/// Fitted peak parameters and net-count accounting for a single ROI.
///
/// Parameter layout (`params` / `param_errs`):
/// - `FitType::Gaussian`: `[amplitude, mu, sigma]` (native standard deviation $\sigma$, not $\sigma^2$)
/// - `FitType::SkewedGaussian`: `[area, mu, sigma, tau]` (Bortel low-energy exponential tail)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    pub region_lower: Option<f64>,
    pub region_upper: Option<f64>,
    pub lower: f64,
    pub upper: f64,

    pub params: Array1<f64>,
    pub param_errs: Array1<f64>,

    pub bkg_params: Option<Array1<f64>>,
    pub bkg_est_channels: i32,

    // --- Peak & continuum counts ---
    pub g: f64,
    pub b: f64,
    pub n: f64,
    pub peak_area: f64,
    pub g_err: f64,
    pub b_err: f64,
    pub n_err: f64,
    pub peak_area_err: f64,
}

const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

impl Fit {
    /// Amplitude (for `Gaussian`) or area (for `SkewedGaussian`): `params[0]`.
    pub fn a(&self) -> f64 {
        self.params[0]
    }

    /// Peak center $\mu$: `params[1]`.
    pub fn mu(&self) -> f64 {
        self.params[1]
    }

    /// Gaussian standard deviation $\sigma$: `params[2]`.
    pub fn sigma(&self) -> f64 {
        self.params[2]
    }

    /// Gaussian FWHM ($2\sqrt{2\ln 2}\,\sigma$).
    pub fn fwhm(&self) -> f64 {
        FWHM_PER_SIGMA * self.params[2]
    }

    /// Bortel low-energy tail parameter $\tau$ (present for `FitType::SkewedGaussian`).
    pub fn tau(&self) -> Option<f64> {
        self.params.get(3).copied()
    }

    pub fn a_err(&self) -> f64 {
        self.param_errs[0]
    }

    pub fn mu_err(&self) -> f64 {
        self.param_errs[1]
    }

    pub fn sigma_err(&self) -> f64 {
        self.param_errs[2]
    }

    pub fn fwhm_err(&self) -> f64 {
        FWHM_PER_SIGMA * self.param_errs[2]
    }

    pub fn tau_err(&self) -> Option<f64> {
        self.param_errs.get(3).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_accessors_and_serde() {
        let fit = Fit {
            region_lower: Some(600.0),
            region_upper: Some(720.0),
            lower: 640.0,
            upper: 680.0,
            params: Array1::from_vec(vec![100.0, 661.7, 2.0]),
            param_errs: Array1::from_vec(vec![5.0, 0.2, 0.1]),
            bkg_params: Some(Array1::from_vec(vec![1.0, 2.0])),
            bkg_est_channels: 3,
            g: 10.0,
            b: 2.0,
            n: 8.0,
            peak_area: 8.0,
            g_err: 3.0,
            b_err: 1.0,
            n_err: 3.16,
            peak_area_err: 3.16,
        };

        assert!((fit.a() - 100.0).abs() < 1e-12);
        assert!((fit.mu() - 661.7).abs() < 1e-12);
        assert!((fit.sigma() - 2.0).abs() < 1e-12);
        assert!((fit.fwhm() - 4.709_640_09).abs() < 1e-8);
        assert!((fit.a_err() - 5.0).abs() < 1e-12);
        assert!((fit.mu_err() - 0.2).abs() < 1e-12);
        assert!((fit.sigma_err() - 0.1).abs() < 1e-12);
        assert!((fit.fwhm_err() - 0.235_482_004_5).abs() < 1e-9);
        assert_eq!(fit.tau(), None);

        let json = serde_json::to_string(&fit).unwrap();
        let decoded: Fit = serde_json::from_str(&json).unwrap();
        assert_eq!(fit, decoded);

        assert_eq!("SkewedGaussian".parse::<FitType>().unwrap(), FitType::SkewedGaussian);
        assert_eq!("Stepped".parse::<BkgType>().unwrap(), BkgType::Stepped);
    }
}
