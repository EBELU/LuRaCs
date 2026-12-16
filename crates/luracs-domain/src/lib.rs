//! Core domain types for `LuRaCs` gamma-ray spectroscopy.
//!
//! This crate owns the toolkit-agnostic data models shared across acquisition,
//! file I/O, analysis, and UI crates:
//!
//! - **Spectra**: [`Spectrum`], [`SpectrumData`], and [`convert_background_to_spectrum`].
//! - **Regions of interest (ROIs)**: [`Roi`], [`CountField`], [`RoiEvent`], and [`RoiViewState`].
//! - **Instruments**: [`GenericInstrument`] templates and calibrated [`UniqueInstrument`] instances.
//! - **Nuclides & emissions**: [`NuclideView`], [`CustomNuclide`], [`Emission`], and [`EmissionSummary`].
//! - **Reports**: [`MeasurementReport`] and [`GroundMeasurement`].
//! - **Time & units**: [`datetime`] helpers and [`quantity_repr::Repr`] serde bridges.
//! - **Visual primitives**: [`Color`] and [`Stroke`].
//!
//! # Examples
//!
//! ```
//! use luracs_domain::{GenericInstrument, Spectrum, SpectrumData, UniqueInstrument};
//! use ndarray::Array1;
//!
//! let mut spec = Spectrum::new(4, "Cs-137");
//! spec.apply_calibration(vec![2.0, 0.0]);
//!
//! let template = GenericInstrument {
//!     model: "NaI-3x3".into(),
//!     ..Default::default()
//! };
//! spec.set_instrument(UniqueInstrument::from_template("Det-1", &template));
//! spec.set_foreground(
//!     SpectrumData {
//!         y_axis: Array1::from_vec(vec![10.0, 20.0, 30.0, 40.0]),
//!         channels: 4,
//!         total_counts: 100,
//!         live_time: 10.0,
//!         real_time: Some(10.0),
//!         avg_dose_rate: None,
//!         avg_cps: None,
//!         start_date: None,
//!         end_date: None,
//!         spectrum_name: Some("Cs-137".into()),
//!         instrument: None,
//!     },
//!     None,
//! );
//!
//! assert_eq!(spec.get_channel_from_energy(4.0), 2);
//! assert_eq!(spec.get_foreground(false, true).unwrap()[1], 2.0);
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
