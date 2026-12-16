//! Detector instrument templates ([`GenericInstrument`]) and calibrated instances ([`UniqueInstrument`]).

use super::quantity_helper::opt_vec_quantity_serde;
use luracs_numerics::Quantity;
use ndarray::Array2;
use serde::{Deserialize, Serialize};
use std::ops::{Deref, DerefMut};

use luracs_numerics::EfficiencySignature;
use luracs_numerics::ResolutionSignature;

/// Reusable detector model template storing shared geometry, resolution, efficiency, and response data.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GenericInstrument {
    /// Model designation (e.g., `"NaI-3x3"`).
    pub model: String,
    /// Detector manufacturer name.
    pub manufacturer: String,
    /// Detector family or technology (e.g., `"Scintillator"`, `"HPGe"`).
    pub detector_type: String,

    /// Active crystal or sensing material (e.g., `"NaI(Tl)"`, `"Ge"`).
    pub detector_material: Option<String>,
    /// Active volume geometry (e.g., `"Cylinder"`, `"Cube"`).
    pub detector_shape: Option<String>,

    /// Active detector dimensions in `cm`, each carrying its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::cm")]
    pub detector_dimensions_cm: Option<Vec<Quantity>>,

    /// Functional form of the energy-resolution (FWHM) calibration curve.
    pub resolution_fn: Option<ResolutionSignature>,
    /// Fitted parameters for [`Self::resolution_fn`].
    pub resolution_params: Option<Vec<f64>>,
    /// Reference energies in `keV` used to fit the resolution curve.
    pub resolution_e_points: Option<Vec<f64>>,

    /// Measured FWHM values at [`Self::resolution_e_points`], each carrying its own uncertainty.
    // NOTE: Serialized as dimensionless because FWHM may be stored in `keV` or channels.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub resolution_fwhm_points: Option<Vec<Quantity>>,

    /// Timestamp when the resolution calibration was created.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub resolution_created: Option<jiff::ZonedDateTime>,

    /// Functional form of the intrinsic full-energy peak efficiency curve.
    pub int_efficiency_fn: Option<EfficiencySignature>,

    /// Fitted parameters for [`Self::int_efficiency_fn`], each carrying its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub int_efficiency_params: Option<Vec<Quantity>>,

    /// Reference energies in `keV` used to fit the efficiency curve.
    pub int_efficiency_e_points: Option<Vec<f64>>,

    /// Measured efficiency values at [`Self::int_efficiency_e_points`], each carrying its own uncertainty.
    #[serde(with = "opt_vec_quantity_serde::dimensionless")]
    pub int_efficiency_eff_points: Option<Vec<Quantity>>,

    /// Timestamp when the intrinsic efficiency calibration was created.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub int_efficiency_created: Option<jiff::ZonedDateTime>,
    /// Free-text description of the efficiency calibration geometry or source.
    pub int_efficiency_description: Option<String>,

    /// Detector response matrix mapping incident photon energies to channel responses.
    pub response_matrix: Option<Array2<f64>>,
    /// Expected `[rows, cols]` dimensions of [`Self::response_matrix`].
    // INVARIANT: When both are `Some`, `response_matrix_shape` matches `[rows, cols]` of `response_matrix`.
    pub response_matrix_shape: Option<[usize; 2]>,

    /// Free-text notes about the instrument template.
    pub remark: String,
}

impl GenericInstrument {
    /// Returns a cloned copy of this instrument template.
    pub fn get_copy(&self) -> Self {
        self.clone()
    }
}

/// Physical detector instance combining a [`GenericInstrument`] template with energy calibration.
///
/// Dereferences to [`GenericInstrument`] so shared detector properties can be
/// accessed directly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UniqueInstrument {
    /// Unique identifier or user-assigned name for this physical detector.
    pub name: String,

    /// Polynomial degree of [`Self::calibration_coefficients`].
    pub calibration_poly_order: Option<u32>,
    /// Energy calibration polynomial coefficients mapping channel index to `keV`.
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Reference peak energies in `keV` used for energy calibration.
    pub calibration_energy_points: Option<Vec<f64>>,
    /// Channel centroids corresponding to [`Self::calibration_energy_points`].
    pub calibration_channel_points: Option<Vec<f64>>,
    /// Timestamp when the energy calibration was performed.
    #[serde(default, with = "crate::datetime::serde_zoned::optional")]
    pub calibration_date: Option<jiff::ZonedDateTime>,

    /// Underlying detector model properties inherited from a [`GenericInstrument`].
    // NOTE: Flattened into the top-level JSON object for legacy schema compatibility;
    // field names on `UniqueInstrument` must not collide with `GenericInstrument`.
    #[serde(flatten)]
    pub generic: GenericInstrument,
}

impl UniqueInstrument {
    /// Creates an uncalibrated instance named `name` by cloning `template`.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_domain::{GenericInstrument, UniqueInstrument};
    ///
    /// let template = GenericInstrument {
    ///     model: "NaI-3x3".to_string(),
    ///     ..Default::default()
    /// };
    /// let unit = UniqueInstrument::from_template("Det-01", &template);
    /// assert_eq!(unit.name, "Det-01");
    /// assert_eq!(unit.model, "NaI-3x3");
    /// ```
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
