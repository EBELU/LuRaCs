//! Weighted polynomial regression and composable ROI gamma-peak fitting.

pub mod fit_result;
pub mod gaussian_fitter;
pub mod polyfit;

pub use fit_result::*;
pub use gaussian_fitter::*;
pub use polyfit::*;
