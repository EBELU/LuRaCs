//! Core domain data types for gamma-ray spectroscopy in `LuRaCs`.
//!
//! This crate owns UI-independent domain models shared across acquisition,
//! file I/O, numerical analysis, and presentation crates:
//!
//! - **Spectra**: [`Spectrum`], [`SpectrumData`], and [`convert_background_to_spectrum`]
//! - **Regions of interest (ROIs)**: [`Roi`], [`CountField`], [`RoiEvent`], and [`RoiViewState`]
//! - **Instruments**: [`GenericInstrument`] templates and calibrated [`UniqueInstrument`] instances
//! - **Nuclides & emissions**: [`Emission`], [`EmissionSummary`], [`CustomNuclide`], and [`NuclideView`]
//! - **Reports & timestamps**: [`MeasurementReport`], [`GroundMeasurement`], and [`datetime`]
//! - **Plot styling & quantities**: [`Color`], [`Stroke`], and [`luracs_numerics::Quantity`] serde helpers
//!
//! # Quickstart
//!
//! ```
//! use luracs_domain::{Spectrum, SpectrumData};
//! use ndarray::Array1;
//!
//! let mut spec = Spectrum::new(4, "Cs-137");
//! spec.set_foreground(
//!     SpectrumData {
//!         y_axis: Array1::from_vec(vec![10.0, 40.0, 20.0, 5.0]),
//!         channels: 4,
//!         total_counts: 75,
//!         live_time: 10.0,
//!         real_time: Some(10.2),
//!         avg_dose_rate: None,
//!         avg_cps: None,
//!         start_date: None,
//!         end_date: None,
//!         spectrum_name: Some("Cs-137".to_string()),
//!         instrument: None,
//!     },
//!     None,
//! );
//! spec.apply_calibration(vec![10.0, 0.0]); // E (keV) = 10 * channel
//!
//! let cps = spec.get_foreground(false, true).unwrap();
//! assert_eq!(cps[1], 4.0);
//! assert_eq!(spec.get_channel_from_energy(20.0), 2);
//! ```

#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(dead_code, reason = "container API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

mod color;
mod converters;
pub mod datetime;
mod instrument;
mod nuclide;
mod quantity_helper;
mod report_template;
mod roi;
mod spectrum;

#[allow(unused_imports)]
pub use color::{Color, Stroke};
pub use converters::convert_background_to_spectrum;
pub use instrument::*;
pub use nuclide::*;
pub use quantity_helper::*;
pub use report_template::*;
pub use roi::*;
pub use spectrum::*;
