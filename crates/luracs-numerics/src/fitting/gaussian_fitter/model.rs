use std::ops::{Add, AddAssign};

use nalgebra::DMatrix;
use rslmfit::models::{
    Bortel, CrystalBall, ErfcStep, Gaussian, Hypermet, Polynomial, Quadratic, Voigt,
};
use rslmfit::{FitReport, GaussOrder, Model, ParamId};

use super::continuum::pivoted_to_descending;
use super::postprocess::sub_covariance;
use super::{FitError, FitterResult};
use crate::fitting::fit_result::{BkgType, FitType};

pub(super) type ExtractedContinuum = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize, Option<f64>);

pub(super) enum ContinuumHandle {
    Linear(Polynomial),
    None,
    Quadratic(Quadratic),
    Stepped(Polynomial, ErfcStep),
}

pub(super) enum PeakHandle {
    Bortel(Bortel),
    CrystalBall(CrystalBall),
    Gaussian(Gaussian),
    Hypermet(Hypermet),
    Voigt(Voigt),
}

pub(super) struct ComposedRoiModel {
    pub(super) continuum: ContinuumHandle,
    pub(super) integrated_bins: bool,
    pub(super) model: Model<f64>,
    pub(super) peaks: Vec<PeakHandle>,
}

impl ComposedRoiModel {
    pub(super) fn build(
        fit_type: FitType,
        bkg_type: BkgType,
        n_peaks: usize,
        x_mid: f64,
        bin_width: Option<f64>,
    ) -> FitterResult<Self> {
        let mut peaks = Vec::with_capacity(n_peaks);
        let mut model: Option<Model<f64>> = None;

        for idx in 0..n_peaks {
            let prefix = format!("p{idx}_");
            let (handle, comp_model) = match fit_type {
                FitType::SkewedGaussian => {
                    let bortel = Bortel::new(prefix);
                    let comp = Model::from(bortel.clone());
                    (PeakHandle::Bortel(bortel), comp)
                }
                FitType::Voigt => {
                    let voigt = Voigt::new(prefix);
                    let comp = Model::from(voigt.clone());
                    (PeakHandle::Voigt(voigt), comp)
                }
                FitType::CrystalBall => {
                    let cb_model = CrystalBall::new(prefix);
                    let comp = Model::from(cb_model.clone());
                    (PeakHandle::CrystalBall(cb_model), comp)
                }
                FitType::Hypermet => {
                    let hm_model = Hypermet::new(prefix);
                    let comp = Model::from(hm_model.clone());
                    (PeakHandle::Hypermet(hm_model), comp)
                }
                FitType::Gaussian | FitType::None => {
                    let gauss = Gaussian::new(prefix);
                    let comp = Model::from(gauss.clone());
                    (PeakHandle::Gaussian(gauss), comp)
                }
            };
            peaks.push(handle);
            model = Some(match model {
                None => comp_model,
                Some(acc) => Add::add(acc, comp_model),
            });
        }

        let Some(mut model) = model else {
            return Err(FitError::EmptyBounds);
        };
        let integrate_dx = bin_width.filter(|&dx| dx.is_finite() && dx > 0.0_f64);
        let mut integrated_bins = if let Some(dx) = integrate_dx
            && matches!(bkg_type, BkgType::None | BkgType::Linear)
            && let Ok(integrated) = model.clone().integrate_bins(dx, GaussOrder::Five)
        {
            model = integrated;
            true
        } else {
            false
        };

        let continuum = match bkg_type {
            BkgType::None => ContinuumHandle::None,
            BkgType::Linear => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                AddAssign::add_assign(&mut model, lin.clone());
                ContinuumHandle::Linear(lin)
            }
            BkgType::Quadratic => {
                let quad = Quadratic::new("bkg_").with_pivot(x_mid);
                AddAssign::add_assign(&mut model, quad.clone());
                ContinuumHandle::Quadratic(quad)
            }
            BkgType::Stepped => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                let step = ErfcStep::new("step_");
                AddAssign::add_assign(&mut model, lin.clone());
                AddAssign::add_assign(&mut model, step.clone());
                ContinuumHandle::Stepped(lin, step)
            }
        };

        if let Some(dx) = integrate_dx
            && !integrated_bins
            && let Ok(integrated) = model.clone().integrate_bins(dx, GaussOrder::Five)
        {
            model = integrated;
            integrated_bins = true;
        }

        Ok(Self {
            continuum,
            integrated_bins,
            model,
            peaks,
        })
    }

    pub(super) fn extract_continuum(
        &self,
        report: &FitReport<f64>,
        x_mid: f64,
    ) -> ExtractedContinuum {
        match &self.continuum {
            ContinuumHandle::None => (None, None, 0, None),
            ContinuumHandle::Linear(lin) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0_f64);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, None)
            }
            ContinuumHandle::Quadratic(quad) => {
                let c0 = report.value(quad.c0()).unwrap_or(0.0_f64);
                let c1 = report.value(quad.c1()).unwrap_or(0.0_f64);
                let c2 = report.value(quad.c2()).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1, c2], x_mid);
                let cov = sub_covariance(
                    report,
                    &[quad.c0().as_str(), quad.c1().as_str(), quad.c2().as_str()],
                );
                (Some(coeffs), cov, 2, None)
            }
            ContinuumHandle::Stepped(lin, step) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0_f64);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0_f64);
                let step_val = report.value(step.step()).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, Some(step_val))
            }
        }
    }
}

impl PeakHandle {
    pub(super) fn center_name(&self) -> ParamId {
        match self {
            Self::Gaussian(gauss) => gauss.center(),
            Self::Bortel(bortel) => bortel.center(),
            Self::Voigt(voigt) => voigt.center(),
            Self::CrystalBall(cb_model) => cb_model.center(),
            Self::Hypermet(hm_model) => hm_model.center(),
        }
    }

    pub(super) fn param_names(&self) -> Vec<ParamId> {
        match self {
            Self::Gaussian(gauss) => vec![gauss.amplitude(), gauss.center(), gauss.sigma()],
            Self::Bortel(bortel) => vec![
                bortel.area(),
                bortel.center(),
                bortel.sigma(),
                bortel.tau(),
            ],
            Self::Voigt(voigt) => vec![voigt.area(), voigt.center(), voigt.sigma(), voigt.gamma()],
            Self::CrystalBall(cb_model) => vec![
                cb_model.amplitude(),
                cb_model.center(),
                cb_model.sigma(),
                cb_model.alpha(),
                cb_model.n(),
            ],
            Self::Hypermet(hm_model) => vec![
                hm_model.area(),
                hm_model.center(),
                hm_model.sigma(),
                hm_model.tail_fraction(),
                hm_model.tau(),
                hm_model.step_amplitude(),
            ],
        }
    }

    pub(super) fn sigma_name(&self) -> ParamId {
        match self {
            Self::Gaussian(gauss) => gauss.sigma(),
            Self::Bortel(bortel) => bortel.sigma(),
            Self::Voigt(voigt) => voigt.sigma(),
            Self::CrystalBall(cb_model) => cb_model.sigma(),
            Self::Hypermet(hm_model) => hm_model.sigma(),
        }
    }
}
