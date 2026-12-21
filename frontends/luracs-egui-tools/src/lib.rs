//! Promoted analytical and library workbench panels (calibration, resolution,
//! efficiency, deconvolution, peak features, and data library).

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(clippy::too_many_lines)]
#![allow(dead_code, reason = "egui analytical tool API used by workbench and tests")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

extern crate craft_ui_contract as craft_ui;

mod calibration;
mod data_library;
pub mod deconvolution;
mod efficiency;
mod peak_features;
mod photofraction;
mod resolution;
mod snip;

pub use calibration::CalibrationWindow;
pub use data_library::*;
pub use deconvolution::DeconvolutionWindow;
pub use efficiency::EfficiencyWindow;
pub use peak_features::{PeakFeatureRow, PeakFeaturesWindow};
pub use photofraction::PhotofractionWindow;
pub use resolution::ResolutionWindow;
pub use snip::SnipWindow;
