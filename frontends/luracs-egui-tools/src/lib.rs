//! Promoted analytical and library workbench panels (calibration, resolution,
//! efficiency, deconvolution, peak features, and data library).

extern crate craft_ui_contract as craft_ui;

mod calibration;
mod data_library;
pub mod deconvolution;
mod efficiency;
mod peak_features;
mod resolution;
mod snip;
mod spectrum_edit;

pub use calibration::CalibrationWindow;
pub use data_library::*;
pub use deconvolution::DeconvolutionWindow;
pub use efficiency::EfficiencyWindow;
pub use peak_features::{PeakFeatureRow, PeakFeaturesWindow};
pub use resolution::ResolutionWindow;
pub use snip::SnipWindow;
pub use spectrum_edit::SpectrumEditWindow;
