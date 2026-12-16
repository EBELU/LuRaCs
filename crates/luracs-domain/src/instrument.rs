//! Detector instrument templates and individually calibrated detector instances.
//!
//! [`GenericInstrument`] captures model-level geometry, resolution, efficiency,
//! and response-matrix properties. [`UniqueInstrument`] extends a template with
//! per-unit energy calibration via [`Deref`]/[`DerefMut`].

use super::quantity_helper::opt_vec_quantity_serde;
use luracs_numerics::Quantity;
use ndarray::Array2;
use serde::{Deserialize, Serialize};
use std::ops::{Deref, DerefMut};

use luracs_numerics::EfficiencySignature;
use luracs_numerics::ResolutionSignature;

/// Model-level detector specification shared across instruments of the same type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GenericInstrument {
    /// Instrument model designation (e.g. `"NaI-3x3"`).
    pub model: String,
    /// Detector manufacturer name.
    pub manufacturer: String,
    /// Detector family (e.g. `"Scintillator"`, `"HPGe"`).
    pub detector_type: String,

    /// Active crystal or sensor material (e.g. `"NaI(Tl)"`, `"LaBr3(Ce)"`).
    pub detector_material: Option<String>,
    /// Crystal geometry label (e.g. `"Cylinder"`, `"Box"`).
    pub detector_shape: Option<String>,

    /// Crystal dimensions in `cm`; each entry carries its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::cm")]
    pub detector_dimensions_cm: Option<Vec<Quantity>>,

    /// Parametric FWHM resolution curve model.
    pub resolution_fn: Option<ResolutionSignature>,
    /// Fitted parameters for [`Self::resolution_fn`].
    pub resolution_params: Option<Vec<f64>>,
    /// Reference energies in `keV` used to fit the resolution curve.
    pub resolution_e_points: Option<Vec<f64>>,

    /// Measured FWHM values at [`Self::resolution_e_points`]; each carries its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub resolution_fwhm_points: Option<Vec<Quantity>>,

    /// Timestamp when the resolution calibration was created.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub resolution_created: Option<jiff::ZonedDateTime>,

    /// Parametric intrinsic efficiency curve model.
    pub int_efficiency_fn: Option<EfficiencySignature>,

    /// Fitted intrinsic efficiency parameters; each carries its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub int_efficiency_params: Option<Vec<Quantity>>,

    /// Reference energies in `keV` used to fit the intrinsic efficiency curve.
    pub int_efficiency_e_points: Option<Vec<f64>>,

    /// Measured intrinsic efficiency points at [`Self::int_efficiency_e_points`];
    /// each carries its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub int_efficiency_eff_points: Option<Vec<Quantity>>,

    /// Timestamp when the intrinsic efficiency calibration was created.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub int_efficiency_created: Option<jiff::ZonedDateTime>,
    /// Free-text description of the intrinsic efficiency measurement geometry.
    pub int_efficiency_description: Option<String>,

    /// Detector response matrix mapping incident energy bins to measured channels.
    pub response_matrix: Option<Array2<f64>>,
    /// Expected `[rows, cols]` dimensions of [`Self::response_matrix`].
    pub response_matrix_shape: Option<[usize; 2]>,

    /// Free-text notes about the detector model.
    pub remark: String,
}

/// Specific physical detector instance with its own energy calibration.
///
/// Dereferences to [`GenericInstrument`] for direct access to model-level
/// geometry, resolution, and efficiency fields.
///
/// # Examples
///
/// ```
/// use luracs_domain::{GenericInstrument, UniqueInstrument};
///
/// let template = GenericInstrument {
///     model: "NaI-3x3".into(),
///     manufacturer: "Acme".into(),
///     ..Default::default()
/// };
/// let mut det = UniqueInstrument::from_template("Det-1", &template);
/// det.calibration_coefficients = Some(vec![0.5, 0.0]);
///
/// assert_eq!(det.name, "Det-1");
/// assert_eq!(det.model, "NaI-3x3");
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UniqueInstrument {
    /// Unique name or serial identifier for this detector unit.
    pub name: String,

    /// Degree of the energy-calibration polynomial.
    pub calibration_poly_order: Option<u32>,
    /// Energy-calibration polynomial coefficients in descending degree order
    /// (`[a_n, …, a_0]`, producing `keV` from channel index).
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Reference peak energies in `keV` used for energy calibration.
    pub calibration_energy_points: Option<Vec<f64>>,
    /// Measured peak centroids in channels corresponding to [`Self::calibration_energy_points`].
    pub calibration_channel_points: Option<Vec<f64>>,
    /// Timestamp when the energy calibration was performed.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub calibration_date: Option<jiff::ZonedDateTime>,

    /// Inherited model-level detector specification.
    // NOTE: `#[serde(flatten)]` keeps serialized JSON flat so existing instrument
    // library files deserialize without a nested `"generic"` wrapper object.
    #[serde(flatten)]
    pub generic: GenericInstrument,
}

impl GenericInstrument {
    /// Returns a deep clone of this instrument template.
    pub fn get_copy(&self) -> Self {
        self.clone()
    }
}

impl UniqueInstrument {
    /// Creates a named [`UniqueInstrument`] cloned from `template` with no energy calibration yet.
    pub fn from_template(name: impl Into<String>, template: &GenericInstrument) -> Self {
        Self {
            name: name.into(),
            calibration_poly_order: None,
            calibration_coefficients: None,
            calibration_energy_points: None,
            calibration_channel_points: None,
            calibration_date: None,
            generic: template.clone(),
        }
    }
}

impl Deref for UniqueInstrument {
    type Target = GenericInstrument;

    fn deref(&self) -> &Self::Target {
        &self.generic
    }
}

impl DerefMut for UniqueInstrument {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.generic
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quantity_helper::{cm, dimensionless};

    #[test]
    fn test_generic_and_unique_instrument_lifecycle_and_serde() {
        let generic = GenericInstrument {
            model: "NaI-3x3".to_string(),
            manufacturer: "Acme".to_string(),
            detector_type: "Scintillator".to_string(),
            detector_dimensions_cm: Some(vec![Quantity::new(7.62, 0.1, cm())]),
            resolution_fwhm_points: Some(vec![Quantity::new(45.0, 1.0, dimensionless())]),
            ..Default::default()
        };
        let copy = generic.get_copy();
        assert_eq!(copy.model, "NaI-3x3");

        let mut unique = UniqueInstrument::from_template("Det-1", &generic);
        assert_eq!(unique.name, "Det-1");
        assert_eq!(unique.model, "NaI-3x3");
        unique.remark = "updated".to_string();
        assert_eq!(unique.generic.remark, "updated");

        let json = serde_json::to_string(&unique).unwrap();
        let decoded: UniqueInstrument = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.name, "Det-1");
        assert_eq!(decoded.detector_dimensions_cm.as_ref().unwrap().len(), 1);
    }
}
